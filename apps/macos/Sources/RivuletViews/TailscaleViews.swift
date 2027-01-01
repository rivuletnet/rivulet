import RivuletControl
import RivuletKit
import SwiftUI

#if os(macOS)
import AppKit
#endif

// MARK: - Setup

/// What Tailscale is for, before it is there, and why its login does not go on.
public struct TailscaleAbout: View {
    let setup: TailscaleSetup

    public init(setup: TailscaleSetup) { self.setup = setup }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(TextTable.text(.message, "tailscale_about"))
                .font(.overview(13.5, .body)).foregroundStyle(Theme.t2).lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
            if let problem = setup.problem {
                HStack(spacing: 6) {
                    Label(problem, systemImage: "exclamationmark.triangle").font(.overview(12.5, .subheadline))
                        .foregroundStyle(Theme.danger).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    if let help = setup.problemHelp { HelpTip(help) }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: - Card

/// This device on the tailnet: its state, name, address and how many devices are online
/// and direct; the exit node at the right (below, on a phone). MagicDNS, files, the local
/// network and port mapping open under the ›; the settings open from the gear, which a
/// phone puts in its navigation bar instead.
public struct TailscaleCard: View {
    @Bindable var model: TailscaleModel
    let gear: Bool
    /// Starts what the endpoint runs in, while that is off: a phone's VPN.
    let start: (() -> Void)?
    @Environment(\.openURL) private var openURL

    public init(model: TailscaleModel, gear: Bool = true, start: (() -> Void)? = nil) {
        self.model = model
        self.gear = gear
        self.start = start
    }

    private var store: KernelStore { model.store }

    /// The tailnet as it is now: what was last known of it says nothing while nothing runs.
    private var running: TailscaleStatus? {
        guard start == nil, let ts = model.status, ts.state == .running else { return nil }
        return ts
    }

    /// The endpoint in the configuration, for its form.
    private var component: ConfigSummary.Component? {
        store.endpoints.first { $0.name == model.shownName }
    }

    public var body: some View {
        LayerCard {
            if HomeMetrics.compact {
                HStack(alignment: .top, spacing: 12) {
                    head
                    Spacer(minLength: 8)
                    corner
                }
                if let ts = running { ExitNodeControl(store: store, status: ts) }
            } else {
                HStack(alignment: .top, spacing: 16) {
                    head
                    Spacer(minLength: 12)
                    if let ts = running { ExitNodeControl(store: store, status: ts) }
                    corner
                }
            }
            if model.more, let ts = running {
                Divider().overlay(Theme.line)
                facts(ts)
            }
        }
    }

    @ViewBuilder private var head: some View {
        if let start {
            // One just added goes on to its login once it runs.
            let login = model.loggingIn != nil && model.loggingIn == model.shownName
            VStack(alignment: .leading, spacing: 6) {
                state(login ? Labels.tailscaleState(.needsLogin) : L("未启动"), login ? Theme.temporary : Theme.t4)
                Button(login ? TextTable.text(.message, "tailscale_start_login") : L("启动 VPN"), action: start).buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .padding(.leading, 16)
            }
        } else if let ts = model.status {
            identity(ts)
        } else {
            state(L("未启动"), Theme.t4)
        }
    }

    private func state(_ text: String, _ tone: Color) -> some View {
        HStack(spacing: 8) {
            Dot(color: tone)
            Text(text).font(.overview(17, .headline, weight: .semibold))
        }
    }

    /// The gear for the settings, the › for the secondary facts.
    private var corner: some View {
        HStack(spacing: HomeMetrics.compact ? 10 : 2) {
            if gear && component != nil {
                Button { model.editing = true } label: {
                    Image(systemName: "gearshape").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .help(L("这台设备上的设置"))
            }
            if running != nil {
                Button { withAnimation(.easeOut(duration: 0.15)) { model.more.toggle() } } label: {
                    Image(systemName: "chevron.right")
                        .rotationEffect(.degrees(model.more ? 90 : 0))
                        .frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .help(model.more ? L("收起") : L("MagicDNS、文件、本地网络、端口映射"))
            }
        }
        .buttonStyle(.plain)
        .font(.overview(12.5, .subheadline, weight: .semibold))
        .foregroundStyle(Theme.t3)
    }

    private func identity(_ ts: TailscaleStatus) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Dot(color: ts.error != nil ? Theme.danger : ts.tone)
                if ts.state == .running, let node = ts.node {
                    Text(shortTailnetName(node.name, suffix: ts.magicDnsSuffix)).font(.overview(17, .headline, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle)
                } else {
                    Text(Labels.tailscaleState(ts.state)).font(.overview(17, .headline, weight: .semibold))
                }
            }
            switch ts.state {
            case .running:
                let counts = Text(L("在线 %@ · 直连 %@ · 共\u{a0}%@", ts.onlinePeers, ts.directPeers, ts.peers.count))
                    .font(.overview(12.5, .subheadline).monospacedDigit()).foregroundStyle(Theme.t3)
                Group {
                    if HomeMetrics.compact {
                        VStack(alignment: .leading, spacing: 4) {
                            if let address = ts.node?.addresses.first { CopyText(text: address) }
                            counts
                        }
                    } else {
                        HStack(spacing: 14) {
                            if let address = ts.node?.addresses.first { CopyText(text: address) }
                            counts
                        }
                    }
                }
                .padding(.leading, 16)
            case .needsLogin:
                HStack(spacing: 8) {
                    if let s = ts.loginUrl, let url = URL(string: s) {
                        Button(TextTable.text(.button, "login")) { openURL(url) }.buttonStyle(.borderedProminent)
                        Button(L("拷贝链接")) { copy([s]) }
                    } else {
                        Button(TextTable.text(.button, "login")) { store.tailscaleLogin(ts.name) }.buttonStyle(.borderedProminent)
                    }
                }
                .controlSize(.small)
                .padding(.leading, 16)
            case .starting:
                ProgressView().controlSize(.small).padding(.leading, 16)
            default:
                EmptyView()
            }
            if ts.error != nil {
                Text(ts.reasonText).font(.overview(12, .footnote)).foregroundStyle(Theme.danger).lineLimit(2)
                    .textSelection(.enabled).help(ts.reasonHelp ?? "")
                    .padding(.leading, 16)
            }
        }
    }

    private func facts(_ ts: TailscaleStatus) -> some View {
        let rows = ts.deviceFacts
        return VStack(alignment: .leading, spacing: 5) {
            ForEach(rows, id: \.0) { key, value in
                KeyedLine(key, spacing: 14) {
                    Text(value).foregroundStyle(Theme.t1).lineLimit(HomeMetrics.compact ? 2 : 1).truncationMode(.middle)
                }
            }
        }
        .font(.overview(12.5, .subheadline))
        .padding(.leading, HomeMetrics.compact ? 16 : LayerTitle.indent - 8)
        .contextMenu { Button(L("拷贝")) { copy(rows.map { "\($0.0) \($0.1)" }) } }
    }
}

/// Text that copies itself when clicked.
public struct CopyText: View {
    let text: String
    @State private var copied = false

    public init(text: String) { self.text = text }

    public var body: some View {
        Button {
            copy([text])
            copied = true
            Task {
                try? await Task.sleep(for: .seconds(1.2))
                copied = false
            }
        } label: {
            HStack(spacing: 4) {
                Text(text).font(.overview(12.5, .subheadline).monospacedDigit())
                Image(systemName: copied ? "checkmark" : "doc.on.doc").font(.overview(9.5, .caption2))
                    .foregroundStyle(copied ? Theme.ok : Theme.t4)
            }
            .foregroundStyle(Theme.t2)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(L("拷贝"))
    }
}

/// The exit node as a menu: none, or one of the devices offering it. When the app's
/// choice is not what the configuration names, a small 恢复 brings that back. On a phone
/// it is a row of its own under the device.
public struct ExitNodeControl: View {
    let store: KernelStore
    let status: TailscaleStatus

    public init(store: KernelStore, status: TailscaleStatus) {
        self.store = store
        self.status = status
    }

    public var body: some View {
        let options = ExitNodeText.options(status)
        let current = ExitNodeText.current(status)
        if !options.isEmpty || current != nil {
            if HomeMetrics.compact {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) {
                        label
                        Spacer(minLength: 8)
                        restore
                        picker(options, current).fixedSize()
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        label
                        // A menu's words stand in from its edge.
                        picker(options, current).padding(.leading, -12)
                        restore
                    }
                }
                .padding(.leading, 16)
            } else {
                VStack(alignment: .trailing, spacing: 6) {
                    HStack(spacing: 8) {
                        label
                        picker(options, current).fixedSize()
                    }
                    restore
                }
            }
        }
    }

    private var label: some View {
        HStack(spacing: 8) {
            Text(L("出口节点")).font(.overview(12.5, .subheadline)).foregroundStyle(Theme.t3)
            if let exit = status.exitNode, status.exitNodeOff != true, !exit.usable {
                Image(systemName: "exclamationmark.triangle.fill").font(.overview(11, .footnote)).foregroundStyle(Theme.reject)
                    .help(exit.problem ?? L("用不了"))
            }
        }
    }

    @ViewBuilder private var restore: some View {
        if let configured = ExitNodeText.restorable(status) {
            Button(L("恢复 %@", configured)) { store.setExitNode(nil, endpoint: status.name) }
                .controlSize(.small)
                .help(L("回到本机设置里的出口节点"))
        }
    }

    private func picker(_ options: [TailscalePeer], _ current: String?) -> some View {
        Picker(L("出口节点"), selection: Binding(get: { current ?? "" }, set: choose)) {
            Text(L("不用")).tag("")
            Divider()
            ForEach(options, id: \.id) { p in Text(shortTailnetName(p.name, suffix: status.magicDnsSuffix)).tag(p.id) }
            if let current, current.hasPrefix("?") {
                Text(String(current.dropFirst())).tag(current)
            }
        }
        .labelsHidden()
    }

    private func choose(_ id: String) {
        guard id != ExitNodeText.current(status) ?? "" else { return }
        store.chooseExitNode(status.peers.first { $0.id == id }, in: status)
    }
}

// MARK: - Devices

/// One device: its system's symbol, name and roles, its system and address in grey; at
/// the right the latency and how it is reached, or when it was last online.
public struct PeerLine: View {
    let store: KernelStore
    let status: TailscaleStatus
    let peer: TailscalePeer
    @ScaledMetric(relativeTo: .subheadline) private var symbolWidth: CGFloat = 22
    @Environment(\.dynamicTypeSize) private var typeSize

    public init(store: KernelStore, status: TailscaleStatus, peer: TailscalePeer) {
        self.store = store
        self.status = status
        self.peer = peer
    }

    public var body: some View {
        let p = peer
        let online = p.online == true
        HStack(alignment: typeSize.isAccessibilitySize ? .top : .center, spacing: 10) {
            Image(systemName: PeerText.symbol(os: p.os))
                .font(.overview(14, .subheadline))
                .foregroundStyle(Theme.t3)
                .frame(width: symbolWidth)
            TypeStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 5) {
                        Text(shortTailnetName(p.name, suffix: status.magicDnsSuffix))
                            .font(.overview(13, .subheadline, weight: .medium)).foregroundStyle(Theme.t1).lineLimit(1)
                        ForEach(PeerText.roles(p), id: \.symbol) { role in
                            Image(systemName: role.symbol)
                                .font(.overview(11, .footnote))
                                .foregroundStyle(role.active ? Theme.accent : Theme.t4)
                                .help(role.text)
                        }
                    }
                    Text(PeerText.line(p)).font(.overview(11.5, .footnote).monospacedDigit()).foregroundStyle(Theme.t3)
                        .lineLimit(HomeMetrics.compact ? 2 : 1)
                }
                .givesWay()
                Spacer(minLength: 8)
                if store.transfer(to: p, endpoint: status.name) != nil {
                    TransferCell(store: store, peer: p, endpoint: status.name).font(.overview(11.5, .footnote))
                }
                PeerReach(peer: p).keepsWidth()
            }
        }
        .padding(.vertical, 3)
        .opacity(online ? 1 : 0.5)
    }
}

/// The latency once, then a direct or relayed symbol; idle or last online otherwise.
public struct PeerReach: View {
    let peer: TailscalePeer
    @ScaledMetric(relativeTo: .footnote) private var pathWidth: CGFloat = HomeMetrics.compact ? 18 : 14

    public init(peer: TailscalePeer) { self.peer = peer }

    public var body: some View {
        let p = peer
        Group {
            if p.online == nil {
                Text(L("状态未知")).foregroundStyle(Theme.t3)
            } else if p.online == false {
                Text(PeerText.lastOnline(p, now: Date())).foregroundStyle(Theme.t3)
            } else if p.path == .idle || p.latencyMs == nil {
                Text(L("空闲")).foregroundStyle(Theme.t4)
            } else {
                let relayed = p.path == .relay
                HStack(spacing: 5) {
                    Text(Format.ms(p.latencyMs ?? 0)).foregroundStyle(Theme.t1)
                    Image(systemName: relayed ? "arrow.triangle.swap" : "arrow.left.and.right")
                        .font(.overview(10.5, .footnote, weight: .semibold))
                        .foregroundStyle(relayed ? Theme.temporary : Theme.ok)
                        .frame(width: pathWidth)
                }
                .help(relayed ? L("经中继%@", (p.relayName ?? p.relay).map { " \($0)" } ?? "") : TextTable.text(.word, "mode.direct"))
            }
        }
        .font(.overview(12.5, .subheadline).monospacedDigit())
        .lineLimit(1)
    }
}

// MARK: - Details

/// A device's details: its addresses, its path and a ping, the device itself, files to
/// and from it, and the exit node when it offers one. Docked or floating on the Mac, with
/// a close button; a page of its own on a phone.
public struct PeerDetail: View {
    let model: TailscaleModel
    let status: TailscaleStatus
    let peer: TailscalePeer
    /// Picks files to send to the device, the platform's way.
    let sendFiles: (TailscalePeer) -> Void

    public init(model: TailscaleModel, status: TailscaleStatus, peer: TailscalePeer, sendFiles: @escaping (TailscalePeer) -> Void) {
        self.model = model
        self.status = status
        self.peer = peer
        self.sendFiles = sendFiles
    }

    private var store: KernelStore { model.store }

    public var body: some View {
        let p = peer
        let now = Date()
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                header(p)
                DetailSection(L("地址")) {
                    ForEach(p.addresses, id: \.self) { a in
                        DetailRow(a.contains(":") ? "IPv6" : "IPv4") { CopyText(text: a) }
                    }
                    DetailRow("MagicDNS") { CopyText(text: p.name) }
                }
                DetailSection(L("路径")) { path(p) }
                DetailSection(L("设备")) {
                    DetailRow(L("系统")) { Text(PeerText.system(p)) }
                    if let v = p.version { DetailRow("Tailscale") { Text(Self.version(v)).help(v) } }
                    if !p.tags.isEmpty { DetailRow(L("标签")) { Text(p.tags.joined(separator: "  ")) } }
                    if !p.subnets.isEmpty {
                        DetailRow(L("子网")) {
                            Text(p.subnets.joined(separator: L("、")) + (p.subnetsAccepted ? "" : L("（本机未接受）")))
                        }
                    }
                    if p.online != true, let seen = p.lastSeenMs { DetailRow(L("上次在线")) { Text(Format.ago(seen, now: now)) } }
                    if let exp = p.keyExpiryMs { DetailRow(L("密钥到期")) { Text(Format.date(exp)) } }
                }
                files(p, now: now)
                if p.exitNode { exit(p) }
            }
            .padding(18)
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
        }
    }

    /// `1.78.1` of `1.78.1-t0123abcd-g…`.
    public static func version(_ v: String) -> String {
        v.split(separator: "-").first.map(String.init) ?? v
    }

    private func header(_ p: TailscalePeer) -> some View {
        HStack(alignment: .top, spacing: 12) {
            DetailSymbol(name: PeerText.symbol(os: p.os))
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(shortTailnetName(p.name, suffix: status.magicDnsSuffix)).font(.overview(17, .headline, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                    ForEach(PeerText.roles(p), id: \.symbol) { role in
                        Image(systemName: role.symbol).font(.overview(12, .footnote))
                            .foregroundStyle(role.active ? Theme.accent : Theme.t4).help(role.text)
                    }
                }
                HStack(spacing: 6) {
                    Text(PeerText.system(p))
                    if !p.hostname.isEmpty, p.hostname != shortTailnetName(p.name, suffix: status.magicDnsSuffix) {
                        Text("·")
                        Text(p.hostname)
                    }
                }
                .font(.overview(12, .footnote)).foregroundStyle(Theme.t3)
            }
            Spacer(minLength: 4)
            if !HomeMetrics.compact { CloseButton { model.selection = nil } }
        }
    }

    @ViewBuilder private func path(_ p: TailscalePeer) -> some View {
        let online = p.online == true
        let ping = store.pingResult(p, endpoint: status.name)
        DetailRow(L("控制端")) {
            Text(p.online.map { $0 ? L("在线") : L("离线") } ?? L("状态未知")).foregroundStyle(Theme.t2)
        }
        DetailRow(L("方式")) {
            switch p.path {
            case _ where p.online == nil: Text(L("状态未知")).foregroundStyle(Theme.t3)
            case _ where !online: Text(L("离线")).foregroundStyle(Theme.t3)
            case .direct: Text(TextTable.text(.word, "mode.direct")).foregroundStyle(Theme.ok)
            case .relay: Text(L("经中继%@", (p.relayName ?? p.relay).map { " \($0)" } ?? "")).foregroundStyle(Theme.temporary)
            default: Text(p.pathLabel).foregroundStyle(Theme.t3)
            }
        }
        if let d = p.directAddress { DetailRow(TextTable.text(.objectKind, "endpoint")) { CopyText(text: d) } }
        if online, let ms = p.latencyMs { DetailRow(L("延迟")) { Text(Format.ms(ms)) } }
        if let ms = p.lastHandshakeMs { DetailRow(L("最近握手")) { Text(Format.ago(ms, now: Date())) } }
        if let received = p.rxBytes { DetailRow(L("接收")) { Text(Format.bytes(Double(received))) } }
        if let sent = p.txBytes { DetailRow(L("发送")) { Text(Format.bytes(Double(sent))) } }
        TypeStack(spacing: 8) {
            if ping?.state == .running {
                Button(L("停止")) { store.stopPing(p, endpoint: status.name) }
                ProgressView().controlSize(.mini)
            } else {
                Button(ping == nil ? L("探测路径") : L("重新探测")) { store.ping(p, endpoint: status.name) }
                    .disabled(!store.status.isOpen || status.state != .running)
                    .help(L("最多 10 次，直连成功后停止"))
            }
            if let ping {
                Text(ping.text(relayName: relayName))
                    .font(.overview(12, .footnote).monospacedDigit())
                    .foregroundStyle(ping.isFailure ? Theme.danger : Theme.t2)
                    .lineLimit(1).truncationMode(.middle)
                    .help(ping.isFailure ? ping.text(relayName: relayName) : ping.detail(now: Date()))
            }
        }
        .controlSize(.small).padding(.top, 2)
        if let ping, !ping.samples.isEmpty {
            VStack(spacing: 4) {
                HStack {
                    Text(L("已响应 %@/%@", ping.samples.compactMap { $0 }.count, ping.samples.count))
                    Spacer()
                    Text(Format.clock(ping.atMs))
                }.foregroundStyle(Theme.t3)
                ForEach(ping.samples.indices, id: \.self) { i in
                    HStack(spacing: 7) {
                        Text("\(i + 1)").foregroundStyle(Theme.t3).frame(minWidth: 16, alignment: .trailing)
                        if let sample = ping.samples[i] {
                            if sample.directAddress != nil {
                                Text(TextTable.text(.word, "mode.direct")).foregroundStyle(Theme.ok)
                            } else if let relay = sample.relay {
                                Text(L("中继 · ") + relayName(relay)).truncationMode(.middle)
                            } else {
                                Text(L("路径未知")).foregroundStyle(Theme.t3)
                            }
                            Spacer()
                            Text(Format.ms(sample.latencyMs))
                        } else {
                            Text(TextTable.text(.word, "io_kind.timed out")).foregroundStyle(Theme.temporary)
                            Spacer()
                        }
                    }
                }
            }
            .font(.overview(11.5, .footnote).monospacedDigit()).lineLimit(1)
            .padding(9).background(Theme.fill, in: RoundedRectangle(cornerRadius: 8))
        }
    }

    @ViewBuilder private func files(_ p: TailscalePeer, now: Date) -> some View {
        let received = store.received(from: p, endpoint: status.name)
        if p.taildropTarget == true || !received.isEmpty || store.transfer(to: p, endpoint: status.name) != nil {
            DetailSection(L("文件")) {
                if let t = store.transfer(to: p, endpoint: status.name) {
                    TypeStack(spacing: 8) {
                        Image(systemName: "arrow.up.circle").foregroundStyle(Theme.t3)
                        Text(t.filename).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 4)
                        TransferCell(store: store, peer: p, endpoint: status.name)
                        if t.state == .sending { Button(L("取消")) { store.cancelTransfer(t) }.controlSize(.small) }
                    }
                    .font(.overview(12.5, .subheadline))
                }
                ForEach(Array(received.prefix(5).enumerated()), id: \.offset) { _, f in
                    TypeStack(spacing: 8) {
                        Image(systemName: "arrow.down.circle").foregroundStyle(Theme.t3)
                        Text(f.filename).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 4)
                        Text("\(Format.bytes(Double(f.size))) · \(Format.ago(f.atMs, now: now))").foregroundStyle(Theme.t3)
                            .monospacedDigit()
                        #if os(macOS)
                        if let url = f.url {
                            Button { NSWorkspace.shared.activateFileViewerSelecting([url]) } label: {
                                Image(systemName: "magnifyingglass")
                            }
                            .buttonStyle(.borderless)
                            .help(L("在访达中显示"))
                        }
                        #endif
                    }
                    .font(.overview(12.5, .subheadline))
                }
                if p.taildropTarget == true {
                    Button(L("发送文件…")) { sendFiles(p) }
                        .controlSize(.small)
                        .padding(.top, 2)
                }
            }
        }
    }

    private func exit(_ p: TailscalePeer) -> some View {
        DetailSection(L("出口节点")) {
            if p.exitNodeInUse == true {
                HStack(spacing: 8) {
                    Text(L("正在用")).foregroundStyle(Theme.accent).font(.overview(12.5, .subheadline))
                    if let configured = ExitNodeText.restorable(status) {
                        Button(L("恢复 %@", configured)) { store.setExitNode(nil, endpoint: status.name) }.controlSize(.small)
                    } else {
                        Button(L("不用")) { store.chooseExitNode(nil, in: status) }.controlSize(.small)
                    }
                }
            } else {
                Button(L("设为出口节点")) { store.useExitNode(p, in: status) }
                    .controlSize(.small)
                    .disabled(p.online == false)
            }
        }
    }

    /// A DERP region's name for its code, from this peer or the home relay.
    private func relayName(_ code: String) -> String {
        if peer.relay == code, let n = peer.relayName { return n }
        if status.homeRelay == code, let n = status.homeRelayName { return n }
        return code
    }
}

/// What a page of details is about, by its symbol.
struct DetailSymbol: View {
    let name: String
    @ScaledMetric(relativeTo: .body) private var side: CGFloat = 36

    var body: some View {
        Image(systemName: name).font(.overview(16, .body)).foregroundStyle(Theme.t3)
            .frame(width: side, height: side)
            .background(Theme.fill, in: RoundedRectangle(cornerRadius: side * 0.24, style: .continuous))
    }
}

/// A titled group of the details.
public struct DetailSection<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    public init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(title).font(.overview(11, .footnote, weight: .semibold)).foregroundStyle(Theme.t4)
            content
        }
    }
}

/// A label and its value on one line of the details.
public struct DetailRow<Value: View>: View {
    let key: String
    @ViewBuilder var value: Value

    public init(_ key: String, @ViewBuilder value: () -> Value) {
        self.key = key
        self.value = value()
    }

    public var body: some View {
        KeyedLine(key, spacing: 10) {
            value.foregroundStyle(Theme.t1).lineLimit(2).textSelection(.enabled)
            Spacer(minLength: 0)
        }
        .font(.overview(12.5, .subheadline).monospacedDigit())
    }
}

// MARK: - Type sizes

/// Side by side, or one above the other at a phone's largest type sizes.
struct TypeStack<Content: View>: View {
    var alignment: VerticalAlignment = .center
    let spacing: CGFloat
    @ViewBuilder var content: Content
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 3)) : AnyLayout(HStackLayout(alignment: alignment, spacing: spacing))
        layout { content }
    }
}

/// A label in a column of its own before its value; over it at a phone's largest sizes.
struct KeyedLine<Value: View>: View {
    let key: String
    let spacing: CGFloat
    @ViewBuilder var value: Value
    @ScaledMetric(relativeTo: .subheadline) private var column: CGFloat = HomeMetrics.compact ? 78 : 64
    @Environment(\.dynamicTypeSize) private var typeSize

    init(_ key: String, spacing: CGFloat, @ViewBuilder value: () -> Value) {
        self.key = key
        self.spacing = spacing
        self.value = value()
    }

    var body: some View {
        TypeStack(alignment: .firstTextBaseline, spacing: spacing) {
            Text(key).foregroundStyle(Theme.t3)
                .frame(width: typeSize.isAccessibilitySize ? nil : column, alignment: .leading)
            value
        }
    }
}

extension View {
    /// A row's name: on a phone it is cut before the reading at the row's end is.
    func givesWay() -> some View { layoutPriority(HomeMetrics.compact ? 0 : 1) }

    /// A row's reading: whole on a phone.
    func keepsWidth() -> some View { fixedSize(horizontal: HomeMetrics.compact, vertical: false) }
}
