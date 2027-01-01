import AppKit
import RivuletControl
import RivuletViews
import SwiftUI

struct TailscalePage: View {
    @Bindable var model: TailscaleModel
    /// A device to choose, by name, from elsewhere (a log line); cleared once chosen.
    var focus: Binding<String?> = .constant(nil)
    /// The app's settings, for the received files in the endpoint's form.
    var settings: AppSettings?

    private var store: KernelStore { model.store }

    var body: some View {
        let status = model.status
        VStack(spacing: 16) {
            if let status, status.state == .running {
                TailnetHeading(model: model, status: status)
            } else {
                TailscaleCard(model: model)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let status, status.state == .running || !status.peers.isEmpty {
                devices(status)
            } else {
                Spacer(minLength: 0)
            }
        }
        .padding(18)
        .sheet(isPresented: $model.editing) {
            if let name = model.shownName { EndpointSheet(store: store, endpoint: name, settings: settings) }
        }
        // A new endpoint's login: asked for, then its page opened in the browser.
        .onChange(of: store.tailscale, initial: true) {
            if let url = model.continueLogin() { NSWorkspace.shared.open(url) }
        }
        // A device named elsewhere: its endpoint, chosen, once the list has it.
        .onChange(of: FocusKey(name: focus.wrappedValue, peers: store.tailscale.map(\.peers.count)), initial: true) { _, key in
            guard let name = key.name, model.choose(named: name) else { return }
            focus.wrappedValue = nil
        }
        // Latencies and traffic counters change without events: read them again while shown.
        .task(id: store.status.isOpen) {
            guard store.status.isOpen else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3))
                if Task.isCancelled { break }
                await store.refreshTailscale()
            }
        }
    }

    private func devices(_ status: TailscaleStatus) -> some View {
        let directory = model.directory
        let selected = directory.rows.first { $0.id == model.selection }
        return EndpointDirectory(
            search: $model.search, scope: $model.filter.scope,
            scopes: [.all, .online, .direct, .relay, .offline], counts: directory.counts,
            prompt: L("搜索设备、地址或标签"), inspecting: selected != nil
        ) {
            PeerFilterMenu(model: model)
        } rows: { room in
            ScrollViewReader { reader in
                PeerList(model: model, status: status, shown: directory.rows, room: room)
                    .onChange(of: selected?.id, initial: true) { _, id in
                        if let id { reader.scrollTo(id) }
                    }
            }
        } inspector: {
            if let peer = selected {
                PeerDetail(model: model, status: status, peer: peer) {
                    chooseFiles(for: $0, store: store, endpoint: status.name)
                }
                .id(peer.id)
            }
        }
        .onChange(of: selected?.id) { _, id in
            if id == nil { model.selection = nil }
        }
    }
}

/// What choosing a device from elsewhere waits on: the name, and the lists arriving.
private struct FocusKey: Equatable {
    var name: String?
    var peers: [Int]
}

// MARK: - Devices

private struct PeerFilterMenu: View {
    @Bindable var model: TailscaleModel

    var body: some View {
        let filtered = model.filter.exit || model.filter.files
        Menu {
            Toggle(L("能当出口节点"), isOn: $model.filter.exit)
            Toggle(L("能收文件"), isOn: $model.filter.files)
            Divider()
            Button(L("清除筛选")) {
                model.search = ""
                model.filter = TailscaleFilter()
            }
            .disabled(!model.narrowed)
        } label: {
            Image(systemName: filtered ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
                .font(.system(size: 16))
                .foregroundStyle(filtered ? Theme.accent : Theme.t2)
                .frame(width: 28, height: 28).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(OverviewButtonStyle(horizontalInset: 0)).menuIndicator(.hidden)
        .help(model.filter.summary ?? L("按设备能力筛选"))
        .accessibilityLabel(L("按设备能力筛选"))
    }
}

/// The devices, online first; files dropped on one that takes them go to it.
private struct PeerList: View {
    @Bindable var model: TailscaleModel
    let status: TailscaleStatus

    let shown: [TailscalePeer]
    let room: CGFloat

    private var store: KernelStore { model.store }

    var body: some View {
        List(selection: $model.selection) {
            ForEach(shown) { p in
                TailnetRow(store: store, status: status, peer: p, room: room)
                    .tag(p.id)
                    .dropDestination(for: URL.self) { urls, _ in
                        guard p.taildropTarget == true else { return false }
                        store.sendFiles(urls, to: p, endpoint: status.name)
                        return true
                    }
            }
        }
        .listStyle(.inset)
        .scrollContentBackground(.hidden)
        .alternatingRowBackgrounds(.disabled)
        .contextMenu(forSelectionType: String.self) { ids in
            let picked = shown.filter { ids.contains($0.id) }
            if picked.count == 1, let p = picked.first {
                if p.taildropTarget == true {
                    Button(L("发送文件…"), systemImage: "square.and.arrow.up") { chooseFiles(for: p, store: store, endpoint: status.name) }
                }
                if p.exitNode && p.exitNodeInUse != true {
                    Button { store.useExitNode(p, in: status) } label: { Label(menu: L("设为出口节点"), .site) }
                }
                if store.pingResult(p, endpoint: status.name)?.state == .running {
                    Button(L("停止探测"), systemImage: "stop.circle") { store.stopPing(p, endpoint: status.name) }
                } else {
                    Button(L("探测路径"), systemImage: "dot.radiowaves.left.and.right") {
                        model.selection = p.id
                        store.ping(p, endpoint: status.name)
                    }
                    .disabled(!store.status.isOpen || status.state != .running)
                }
                Divider()
            }
            Button(L("拷贝地址"), systemImage: "doc.on.doc") { copy(picked.compactMap(\.addresses.first)) }
            Button(L("拷贝名字"), systemImage: "tag") { copy(picked.map(\.name)) }
        }
        .overlay {
            if shown.isEmpty {
                PeerEmptyState(empty: status.peers.isEmpty, kind: L("设备")) {
                    model.filter = TailscaleFilter()
                    model.search = ""
                }
            }
        }
    }
}

/// Picks files to send to `peer` with the system's open panel.
@MainActor
func chooseFiles(for peer: TailscalePeer, store: KernelStore, endpoint: String) {
    let panel = NSOpenPanel()
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = true
    panel.prompt = L("发送")
    panel.message = L("发送到 %@", peer.hostname.isEmpty ? peer.name : peer.hostname)
    guard panel.runModal() == .OK else { return }
    store.sendFiles(panel.urls, to: peer, endpoint: endpoint)
}


private struct TailnetHeading: View {
    @Bindable var model: TailscaleModel
    let status: TailscaleStatus
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let title = status.node.map { shortTailnetName($0.name, suffix: status.magicDnsSuffix) }
        VStack(alignment: .leading, spacing: 10) {
            EndpointHeading(glyph: "desktopcomputer", color: status.error == nil ? status.tone : Theme.danger,
                            name: title ?? Labels.tailscaleState(status.state), edit: { model.editing = true }) {
                HStack(spacing: 8) {
                    if let ip = status.node?.addresses.first { CopyText(text: ip).layoutPriority(1) }
                    if let suffix = status.magicDnsSuffix { Text(suffix).help(suffix) }
                    Button {
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.16)) { model.more.toggle() }
                    } label: {
                        Image(systemName: model.more ? "info.circle.fill" : "info.circle")
                            .frame(width: 17, height: 17).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help(L("本机网络详情")).accessibilityLabel(L("本机网络详情"))
                }
            } actions: {
                exitMenu
            }
            if status.error != nil {
                Text(status.reasonText).foregroundStyle(Theme.danger).font(.callout)
                    .lineLimit(2).textSelection(.enabled).help(status.reasonHelp ?? "")
            }
            if model.more {
                let facts = status.deviceFacts
                ScrollView {
                    VStack(alignment: .leading, spacing: 7) {
                        ForEach(status.node?.addresses ?? [], id: \.self) { ip in
                            DetailRow(ip.contains(":") ? "IPv6" : "IPv4") { CopyText(text: ip) }
                        }
                        ForEach(facts, id: \.0) { key, value in
                            DetailRow(key) { Text(value).help(value) }
                        }
                    }
                    .padding(14)
                }
                .frame(maxHeight: 130)
                .scrollBounceBehavior(.basedOnSize)
                .modifier(FocusSurface())
                .contextMenu { Button(L("拷贝")) { copy(facts.map { "\($0.0) \($0.1)" }) } }
            }
        }
    }

    @ViewBuilder private var exitMenu: some View {
        let choices = ExitNodeText.options(status)
        let current = ExitNodeText.current(status)
        let configured = ExitNodeText.restorable(status)
        if !choices.isEmpty || current != nil || configured != nil {
            let active = status.exitNodeOff != true ? status.exitNode : nil
            let name = active.map { shortTailnetName($0.peer ?? $0.selector, suffix: status.magicDnsSuffix) } ?? L("不用")
            VStack(alignment: .trailing, spacing: 4) {
                HStack(spacing: 9) {
                    if let active, !active.usable {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.reject)
                            .help(active.problem ?? L("出口节点不可用"))
                    }
                    Text(L("出口节点")).font(.callout).foregroundStyle(.secondary).fixedSize()
                    Menu {
                        Picker(L("出口节点"), selection: Binding(get: { current ?? "" }, set: { id in
                            guard id != (current ?? "") else { return }
                            let peer = choices.first { $0.id == id }
                            guard id.isEmpty || peer != nil else { return }
                            model.store.chooseExitNode(peer, in: status)
                        })) {
                            Text(L("不用")).tag("")
                            Divider()
                            ForEach(choices) { peer in
                                Text(shortTailnetName(peer.name, suffix: status.magicDnsSuffix)).tag(peer.id)
                            }
                            if let current, !choices.contains(where: { $0.id == current }) { Text(name).tag(current) }
                        }
                        .pickerStyle(.inline)
                    } label: {
                        HStack(spacing: 6) {
                            GlyphView(.site)
                            Text(name).lineLimit(1).truncationMode(.middle)
                            Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                        }
                        .padding(.horizontal, 11).frame(height: 30)
                        .background(Theme.raised, in: Capsule())
                        .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 0.5))
                        .contentShape(Capsule())
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                    .help(name).accessibilityLabel(L("出口节点，%@", name))
                }
                if let configured {
                    Button(L("恢复 %@", configured)) { model.store.setExitNode(nil, endpoint: status.name) }
                        .buttonStyle(.link).font(.caption).lineLimit(1).truncationMode(.middle)
                        .help(L("回到本机设置里的出口节点 %@", configured))
                }
            }
            .frame(maxWidth: 255, alignment: .trailing)
        }
    }
}

private struct TailnetRow: View {
    let store: KernelStore
    let status: TailscaleStatus
    let peer: TailscalePeer
    let room: CGFloat

    var body: some View {
        let compact = room < 570
        HStack(spacing: compact ? 8 : 14) {
            Image(systemName: PeerText.symbol(os: peer.os))
                .font(.system(size: 16)).frame(width: 24).foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 5) {
                    Text(shortTailnetName(peer.name, suffix: status.magicDnsSuffix))
                        .font(.system(size: 13, weight: .medium))
                        .truncationMode(.middle).help(peer.name)
                    ForEach(PeerText.roles(peer), id: \.symbol) { role in
                        Image(systemName: role.symbol).font(.system(size: 11))
                            .foregroundStyle(role.active ? Theme.accentText : Theme.t3)
                            .help(role.text).accessibilityLabel(role.text)
                    }
                }
                Text(compact ? (peer.addresses.first ?? PeerText.system(peer)) : PeerText.line(peer))
                    .font(.system(size: 11.5).monospacedDigit()).foregroundStyle(.secondary)
                    .truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if store.transfer(to: peer, endpoint: status.name) != nil {
                TransferCell(store: store, peer: peer, endpoint: status.name).font(.caption)
                    .frame(maxWidth: compact ? 66 : 170, alignment: .trailing)
            } else if room >= 660 {
                PeerTraffic(received: peer.rxBytes, sent: peer.txBytes)
            }
            reach
        }
        .lineLimit(1).frame(height: 38)
    }

    @ViewBuilder private func pingIndicator(_ ping: PeerPing, dense: Bool) -> some View {
        let presence = peer.online.map { $0 ? L("控制端在线") : L("控制端离线") } ?? L("控制端状态未知")
        HStack(spacing: 5) {
            switch ping.state {
            case .running:
                if let sample = ping.samples.last {
                    Text(sample.map { Format.ms($0.latencyMs) } ?? TextTable.text(.word, "io_kind.timed out")).foregroundStyle(Theme.t2)
                }
                Text("\(ping.samples.count + 1)/\(PeerPing.limit)").foregroundStyle(Theme.accentText)
            case .noReply:
                if !dense { Text(presence).foregroundStyle(Theme.t3) }
                Text(L("探测无响应")).foregroundStyle(Theme.temporary)
            case .failed:
                Text(L("探测出错")).foregroundStyle(Theme.temporary)
            case .answered(let result):
                Text(result.directAddress != nil ? TextTable.text(.word, "mode.direct") : result.relay != nil ? L("中继") : L("已响应"))
                Text(Format.ms(result.latencyMs)).foregroundStyle(Theme.t2)
            case .stopped:
                EmptyView()
            }
        }
        .help(presence + "\n" + ping.text { $0 } + "\n" + ping.detail(now: Date()))
    }

    @ViewBuilder private var reach: some View {
        let dense = room < 475
        let layout = dense ? AnyLayout(VStackLayout(alignment: .trailing, spacing: 3))
                           : AnyLayout(HStackLayout(spacing: 8))
        let width: CGFloat = dense ? min(106, room * 0.30) : 206
        Group {
            if let ping = store.pingResult(peer, endpoint: status.name), ping.recent {
                pingIndicator(ping, dense: dense)
            } else if peer.online == false {
                Text(PeerText.lastOnline(peer, now: Date())).foregroundStyle(.secondary)
            } else if peer.online == nil {
                Text(L("状态未知")).foregroundStyle(.secondary)
            } else {
                layout {
                    HStack(spacing: 5) {
                        switch peer.path {
                        case .direct:
                            Image(systemName: "arrow.left.and.right").foregroundStyle(Theme.ok)
                        case .relay:
                            Image(systemName: "arrow.triangle.swap").foregroundStyle(Theme.temporary)
                        default: EmptyView()
                        }
                        Text(peer.pathLabel).foregroundStyle(.secondary).truncationMode(.tail)
                    }
                    .help(peer.pathLabel)
                    if peer.path == .direct || peer.path == .relay {
                        Text(peer.latencyMs.map(Format.ms) ?? "—")
                            .frame(width: dense ? nil : 74, alignment: .trailing)
                    }
                }
            }
        }
        .font(.system(size: dense ? 11.5 : 12.5).monospacedDigit())
        .frame(width: width, alignment: .trailing)
    }
}
