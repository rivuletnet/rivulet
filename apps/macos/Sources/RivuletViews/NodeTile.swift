import RivuletControl
import RivuletKit
import SwiftUI

/// Resolve the effective type, including TLS overrides. A name alone cannot tell us a protocol.
package enum NodePresentation {
    package static let preference = "NodeGridShowsProtocol"

    @MainActor package static func subtitle(_ tag: String, in store: KernelStore) -> String {
        if store.group(tag) != nil || store.role(tag) == .group {
            let kind = store.typeLabel(tag) ?? L("节点组")
            guard let selected = store.selected(tag) else { return kind }
            return kind + " · " + NodeName.short(selected, sources: store.summary.subscriptions)
        }
        let kind = kind(tag, in: store)
        return store.insecure(tag) ? kind + " · " + TextTable.text(.word, "insecure") : kind
    }

    /// What a group uses now, where the subtitle has no room for its kind as well.
    @MainActor package static func member(_ tag: String, in store: KernelStore) -> String? {
        store.selected(tag).map { NodeName.short($0, sources: store.summary.subscriptions) }
    }

    @MainActor private static func kind(_ tag: String, in store: KernelStore) -> String {
        if let value = store.summary.component(tag)?.value, let type = value["type"]?.stringValue,
           !type.isEmpty, type != "unspecified" {
            return store.catalog.label(of: value)
        }
        guard let name = store.typeLabel(tag), !name.isEmpty, name != "unspecified" else {
            // What a subscription downloaded is only looked into when it is used.
            return store.runs ? L("协议未知") : ""
        }
        return name
    }
}

/// The directory, tiles and VoiceOver use the same measurement and failure reason.
package struct NodeLatency: View {
    let result: LatencyResult?
    let testing: Bool
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast

    package init(result: LatencyResult?, testing: Bool = false) {
        self.result = result
        self.testing = testing
    }

    private var ink: Color {
        let tone = LatencyTone(result)
        let amount = scheme == .light ? 0.34 : (tone == .fast ? 0.32 : 0.12)
        return Theme.tone(tone).mix(with: Theme.t1, by: contrast == .increased ? 0.55 : amount)
    }

    package var body: some View {
        Group {
            if testing {
                ProgressView().controlSize(.mini)
            } else if let value = result.flatMap(LatencyText.figure) {
                HStack(alignment: .firstTextBaseline, spacing: 2) {
                    Text(value).monospacedDigit()
                    Text(Format.msUnit).font(.overview(10.5, .caption2))
                }
                .foregroundStyle(ink)
            } else if result?.error != nil {
                ViewThatFits(in: .horizontal) {
                    Text(LatencyText.short(result)).fixedSize()
                    Text(result?.error?.code == .latencyTimeout ? L("超时短标题") : L("失败"))
                }
                .foregroundStyle(ink).lineLimit(1).minimumScaleFactor(0.85)
            } else {
                Text("—").foregroundStyle(.tertiary)
            }
        }
        .font(.overview(12, .footnote))
        .accessibilityLabel(testing ? L("测速中") : LatencyText.short(result))
    }
}

/// Independent click targets: editing and testing never trigger the main action, which is to
/// use the node.
package struct NodeTile: View {
    let model: NodesModel
    let tag: String
    let scope: NodeScope
    let group: String?
    let chosen: Bool
    let udp: Bool
    let split: Bool
    let details: Bool
    let compact: Bool
    let delete: (String) -> Void

    /// `group` is the one whose members show; without one the store says which one a tap is for.
    package init(
        model: NodesModel, tag: String, scope: NodeScope, group: String?, chosen: Bool, udp: Bool, split: Bool,
        details: Bool, compact: Bool = false, delete: @escaping (String) -> Void
    ) {
        self.model = model
        self.tag = tag
        self.scope = scope
        self.group = group
        self.chosen = chosen
        self.udp = udp
        self.split = split
        self.details = details
        self.compact = compact
        self.delete = delete
    }

    package var body: some View {
        let store = model.store
        let provider = model.source(of: tag)
        let name = provider.map { NodeName.short(tag, source: $0) } ?? Labels.outbound(tag)
        let subtitle = NodePresentation.subtitle(tag, in: store)
        let probe = store.runs && store.role(tag) != .block
        let origin = scope == .all ? provider : nil
        // Only the configuration in use has something chosen.
        let use = store.profile == nil ? group ?? store.choice(of: tag) : nil
        let delivery = udp ? "UDP" : chosen && split ? "TCP" : nil
        NodeTileContent(
            model: model, tag: tag, scope: scope, group: use, selected: chosen || udp, delivery: delivery,
            picks: use.map(store.isManual) == true, source: provider != nil, probe: probe,
            name: name, subtitle: subtitle, member: NodePresentation.member(tag, in: store), origin: origin, result: probe ? store.latency(tag) : nil,
            details: details && !(subtitle.isEmpty && origin == nil), compact: compact, delete: delete
        ).equatable()
    }
}

/// A selection changes the shared runtime. Only redraw a tile when its own
/// label, measurement, selection or available actions changed.
private struct NodeTileContent: View, Equatable {
    let model: NodesModel
    let tag: String
    let scope: NodeScope
    /// The group a tap is for, and whether the user picks its member; without one a tap opens
    /// the node's menu.
    let group: String?
    let selected: Bool
    let delivery: String?
    let picks: Bool
    let source: Bool
    let probe: Bool
    let name: String
    let subtitle: String
    let member: String?
    let origin: String?
    let result: LatencyResult?
    let details: Bool
    let compact: Bool
    let delete: (String) -> Void

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.model === rhs.model && lhs.tag == rhs.tag && lhs.scope == rhs.scope && lhs.group == rhs.group &&
            lhs.selected == rhs.selected && lhs.delivery == rhs.delivery && lhs.picks == rhs.picks &&
            lhs.source == rhs.source && lhs.probe == rhs.probe && lhs.name == rhs.name &&
            lhs.subtitle == rhs.subtitle && lhs.member == rhs.member && lhs.origin == rhs.origin && lhs.result == rhs.result &&
            lhs.details == rhs.details && lhs.compact == rhs.compact
    }

    @State private var hovering = false
    #if os(macOS)
    @FocusState private var infoFocused: Bool
    #endif
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var store: KernelStore { model.store }

    var body: some View {
        let inset: CGFloat = compact || !details ? 8 : 11
        #if os(macOS)
        let height: CGFloat = details ? (compact ? 48 : 54) : (compact ? 32 : 36)
        #else
        let height: CGFloat = details ? 60 : 44
        #endif
        let description = [tag, subtitle, origin, delivery, probe ? LatencyText.short(result) : nil]
            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: L("，"))

        ZStack {
            Group {
                if let group {
                    Button { model.use(tag, in: group) } label: { Color.clear.contentShape(Rectangle()) }
                        .accessibilityHint(picks ? L("切换节点") : "")
                } else {
                    Menu { NodeActions(model: model, tag: tag, scope: scope, delete: delete) } label: {
                        Color.clear.contentShape(Rectangle())
                    }
                    .menuStyle(.button).menuIndicator(.hidden)
                }
            }
            .buttonStyle(NodeTileStyle(selected: selected, hovering: hovering))
            .help(description)
            .accessibilityLabel(description)
            .accessibilityAddTraits(selected ? .isSelected : [])

            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: details ? 3 : 2) {
                    if selected && !details { check }
                    Text(name)
                        .font(.overview(13, .subheadline, weight: selected ? .medium : .regular))
                        .truncationMode(.middle)
                        .allowsHitTesting(false).accessibilityHidden(true)
                    if let delivery {
                        Text(delivery).font(.overview(10, .caption2, weight: .medium))
                            .foregroundStyle(Theme.accentText).fixedSize()
                            .allowsHitTesting(false).accessibilityHidden(true)
                    }
                    Spacer(minLength: 0)
                    if details {
                        #if os(macOS)
                        info(source: source)
                        #endif
                        if selected { check }
                    } else {
                        if probe { measurement(result, compact: true) }
                    }
                }
                if details {
                    HStack(spacing: 3) {
                        protocolLabel.font(.overview(11.5, .footnote)).foregroundStyle(.secondary)
                            .truncationMode(.middle)
                            .allowsHitTesting(false).accessibilityHidden(true)
                        Spacer(minLength: 0)
                        if probe { measurement(result, compact: false) }
                    }
                    #if os(macOS)
                    .frame(height: 19)
                    #else
                    .frame(minHeight: 19)
                    #endif
                }
            }
            .lineLimit(1)
            .padding(.horizontal, inset)
            #if os(iOS)
            .padding(.vertical, 8)
            #endif
        }
        #if os(macOS)
        .frame(height: height)
        #else
        .frame(minHeight: height)
        #endif
        // A selection changes both tiles' layout. Keep animation local to pointer feedback.
        .onHover { hovering = $0 }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: hovering)
    }

    @ViewBuilder private var protocolLabel: some View {
        if let origin, subtitle.isEmpty {
            Text(origin)
        } else if let origin {
            ViewThatFits(in: .horizontal) {
                Text(subtitle + " · " + origin).fixedSize()
                Text(subtitle)
            }
        } else if let member {
            ViewThatFits(in: .horizontal) {
                Text(subtitle).fixedSize()
                Text(member)
            }
        } else {
            Text(subtitle)
        }
    }

    private var check: some View {
        Image(systemName: details ? "checkmark.circle.fill" : "checkmark")
            .font(.system(size: details ? 13.5 : 10.5, weight: details ? .medium : .semibold))
            .foregroundStyle(Theme.accentText)
            .allowsHitTesting(false).accessibilityHidden(true)
    }

    #if os(macOS)
    private func info(source: Bool) -> some View {
        Group {
            if source {
                Menu {
                    SubscriptionNodeActions(model: model, tag: tag)
                } label: { icon("ellipsis.circle") }
                .menuStyle(.button).menuIndicator(.hidden)
                .help(L("管理订阅节点")).accessibilityLabel(L("管理订阅节点"))
            } else {
                Button(action: edit) { icon("info.circle") }
                    .help(L("查看详情")).accessibilityLabel(L("查看详情"))
            }
        }
        .buttonStyle(.plain)
        .focused($infoFocused)
        .opacity(hovering || infoFocused ? 1 : 0)
    }

    private func icon(_ symbol: String) -> some View {
        Image(systemName: symbol).font(.system(size: 12.5)).foregroundStyle(.secondary)
            .frame(width: 18, height: 20).contentShape(Rectangle())
    }
    #endif

    private func measurement(_ result: LatencyResult?, compact: Bool) -> some View {
        let testing = store.isTesting(tag)
        return Button { store.test([tag]) } label: {
            Group {
                if compact && result?.error != nil && !testing {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 12)).foregroundStyle(Theme.danger)
                } else {
                    NodeLatency(result: result, testing: testing)
                }
            }
            .padding(.leading, compact ? 1 : 3)
            .frame(minWidth: 25, minHeight: 20, alignment: .trailing)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .layoutPriority(1)
        .help(L("单独测速 · ") + LatencyText.short(result))
        .accessibilityLabel(tag + L("，") + (testing ? L("测速中") : LatencyText.short(result)))
        .accessibilityHint(L("单独测速"))
        .disabled(testing || !store.status.isOpen)
    }

    private func edit() {
        // One of the other device's in a followed configuration.
        guard store.editable(model.source(of: tag) ?? tag) else { return }
        if model.source(of: tag) != nil { model.cleanNode(tag, rename: true) }
        else { model.selection = tag }
    }
}

private struct NodeTileStyle: ButtonStyle {
    let selected: Bool
    let hovering: Bool
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var opaque

    func makeBody(configuration: Configuration) -> some View {
        let dark = scheme == .dark
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        let accent = Color.accentColor
        let strong = contrast == .increased
        let solid = opaque || strong || GlassRendering.offscreen
        let base = solid ? Theme.raised : Theme.onAccent.opacity(dark ? 0.06 : 0.74)
        configuration.label
            .background {
                // Only the in-use node gets a backdrop. The grid stays cheap to scroll.
                if selected && !solid {
                    shape.fill(accent.opacity(dark ? 0.22 : 0.14))
                        .glassEffect(.regular, in: shape)
                } else {
                    shape.fill(selected ? base.mix(with: accent, by: 0.20) : base)
                }
                shape.fill(Color.primary.opacity(configuration.isPressed ? 0.06 : hovering ? 0.03 : 0))
                shape.strokeBorder(
                    selected ? Theme.accentText.opacity(strong ? 1 : 0.55) : Color.primary.opacity(strong ? 0.40 : 0.085),
                    lineWidth: strong && selected ? 1.25 : 0.5)
            }
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.982 : 1)
            .animation(reduceMotion ? nil : .smooth(duration: 0.14), value: configuration.isPressed)
    }
}

/// The info button and the contextual menu open the same editable cleaning step.
package struct SubscriptionNodeActions: View {
    let model: NodesModel
    let tag: String

    package init(model: NodesModel, tag: String) {
        self.model = model
        self.tag = tag
    }

    package var body: some View {
        Button(L("重命名…"), systemImage: "pencil") { model.cleanNode(tag, rename: true) }
        Button(L("从订阅中排除…"), systemImage: "minus.circle") { model.cleanNode(tag, rename: false) }
    }
}

/// What a member offers besides being switched to.
package struct NodeActions: View {
    let model: NodesModel
    let tag: String
    let scope: NodeScope
    /// Already open in the editor.
    let editing: Bool
    let delete: (String) -> Void

    package init(model: NodesModel, tag: String, scope: NodeScope, editing: Bool = false, delete: @escaping (String) -> Void) {
        self.model = model
        self.editing = editing
        self.tag = tag
        self.scope = scope
        self.delete = delete
    }

    package var body: some View {
        let store = model.store
        let subscription = store.summary.subscriptions.contains(tag)
        let imported = model.source(of: tag) != nil
        let role = store.role(tag)
        // The rest is the other device's in a followed configuration.
        let editable = store.editable(model.source(of: tag) ?? tag)
        if editing && model.withoutEffect(tag) {
            Button(L("拷贝名称"), systemImage: "doc.on.doc") { copy([tag]) }
            Button(L("删除…"), systemImage: "trash", role: .destructive) { delete(tag) }
        } else if subscription {
            Button(L("更新订阅"), systemImage: "arrow.clockwise") { model.updateSource(tag) }
            if editable {
                Button(L("清洗…"), systemImage: "line.3.horizontal.decrease.circle") {
                    model.selection = tag
                    model.sourceTab = .cleaning
                }
            }
        } else if imported {
            if editable { SubscriptionNodeActions(model: model, tag: tag) }
        } else {
            if !editing && editable { Button(L("编辑…"), systemImage: "slider.horizontal.3") { model.selection = tag } }
            if role == .node {
                Button(L("以此为模板新建…"), systemImage: "plus.square.on.square") {
                    model.beginNewNode(template: tag, in: scope)
                }
            }
        }
        let groups = store.profile != nil ? [] : store.memberships(tag).filter { !$0.selected && store.isManual($0.group) }
        if !groups.isEmpty {
            Section(L("切换到此节点")) {
                ForEach(groups, id: \.group) { entry in
                    // Nothing is connected through the one before while no kernel runs.
                    if !store.runs {
                        Button { store.select(entry.group, tag) } label: { Label(menu: entry.group, .group) }
                    } else { Menu {
                        Section(L("已有连接")) {
                            Button(L("保留连接"), systemImage: "link") { store.select(entry.group, tag, policy: .preserve) }
                            Button(L("等待自然结束"), systemImage: "clock") { store.select(entry.group, tag, policy: .drain) }
                            Divider()
                            Button(L("立即断开"), systemImage: "scissors", role: .destructive) {
                                store.select(entry.group, tag, policy: .disconnect)
                            }
                        }
                    } label: {
                        Label(menu: entry.group, .group)
                    }
                    .disabled(!store.status.isOpen) }
                }
            }
        }
        Divider()
        if store.runs && role != .block {
            Button(TextTable.text(.word, "group_switch_reason.probe"), systemImage: "speedometer") { store.test([tag]) }
                .disabled(!store.status.isOpen || store.isTesting(tag))
        }
        Button(L("拷贝名称"), systemImage: "doc.on.doc") { copy([tag]) }
        if !subscription && !imported && editable {
            Divider()
            Button(L("删除…"), systemImage: "trash", role: .destructive) { delete(tag) }
        }
    }
}
