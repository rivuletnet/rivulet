import RivuletControl
import RivuletKit
import SwiftUI

// MARK: - Card

/// This device in the tunnel: its state, address, listen port and how many peers are
/// online; what went through the endpoint at the right (below, on a phone). Not working
/// here (a key or an address missing) is one of its states, with 设置 to fill them in.
/// The gear opens the form; a phone puts it in its navigation bar instead.
public struct WireGuardCard: View {
    let model: WireGuardModel
    let wg: WireGuardView
    let gear: Bool

    public init(model: WireGuardModel, wg: WireGuardView, gear: Bool = true) {
        self.model = model
        self.wg = wg
        self.gear = gear
    }

    public var body: some View {
        LayerCard {
            HStack(alignment: .top, spacing: 16) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Dot(color: tone)
                        Text(wg.stateText).font(.overview(17, .headline, weight: .semibold))
                    }
                    Group {
                        if wg.works { facts } else { problem }
                        if wg.works && HomeMetrics.compact { traffic }
                    }
                    .padding(.leading, 16)
                }
                Spacer(minLength: 12)
                if wg.works && !HomeMetrics.compact { traffic }
                if gear { gearButton }
            }
        }
    }

    private var tone: Color {
        if !wg.works { return Theme.reject }
        if wg.error != nil { return Theme.danger }
        return wg.state == "running" ? Theme.ok : Theme.t4
    }

    private var facts: some View {
        VStack(alignment: .leading, spacing: 5) {
            let port = Group {
                if let port = wg.boundPort ?? wg.listenPort {
                    Text(L("端口 %@", String(port))).help(wg.listenPort == nil ? L("自动选的，每次启动不同") : "")
                } else {
                    Text(L("端口 自动")).help(L("每次启动随机"))
                }
            }
            let online = Text(L("在线 %@ · 共 %@ 个对端", wg.onlinePeers.map(String.init) ?? "—", wg.peers.count))
                .help(L("180 秒内握过手的对端"))
            Group {
                if HomeMetrics.compact {
                    if let address = wg.addresses.first { CopyText(text: address) }
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 14) { port; online }.lineLimit(1)
                        VStack(alignment: .leading, spacing: 4) { port; online }
                    }
                } else {
                    HStack(spacing: 14) {
                        if let address = wg.addresses.first { CopyText(text: address) }
                        port
                        online
                    }
                }
            }
            .font(.overview(12.5, .subheadline).monospacedDigit()).foregroundStyle(Theme.t3)
            if let e = wg.error {
                Text(e).font(.overview(12, .footnote)).foregroundStyle(Theme.danger).lineLimit(2).textSelection(.enabled)
            }
        }
    }

    private var problem: some View {
        HStack(spacing: 10) {
            if !wg.missing.isEmpty {
                let fields = model.store.catalog.deviceEndpointFields()
                Text(L("缺") + wg.missing.map { fields[$0]?.title ?? $0 }.joined(separator: L("、")))
                    .font(.overview(12.5, .subheadline)).foregroundStyle(Theme.t3)
            }
            Button(L("设置")) { model.editing = true }
                .controlSize(.small)
        }
    }

    private var traffic: some View {
        VStack(alignment: HomeMetrics.compact ? .leading : .trailing, spacing: 4) {
            HStack(spacing: 12) {
                amount(wg.downloaded, "arrow.down")
                amount(wg.uploaded, "arrow.up")
            }
            .labelStyle(.titleAndIcon)
            .font(.overview(12.5, .subheadline).monospacedDigit())
            .foregroundStyle(Theme.t2)
            if let n = wg.activeFlows, n > 0 {
                Text(RivuletLanguage.current.count(.connections, n)).font(.overview(11.5, .footnote).monospacedDigit()).foregroundStyle(Theme.t3)
            }
        }
        .help(L("经过这个端点的流量"))
    }

    /// A list spreads a label's symbol and words apart on a phone.
    @ViewBuilder private func amount(_ bytes: UInt64?, _ symbol: String) -> some View {
        let text = Format.bytes(Double(bytes ?? 0))
        if HomeMetrics.compact {
            HStack(spacing: 4) {
                Image(systemName: symbol)
                Text(text).fixedSize()
            }
        } else {
            Label(text, systemImage: symbol)
        }
    }

    private var gearButton: some View {
        Button { model.editing = true } label: {
            Image(systemName: "gearshape").frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .font(.overview(12.5, .subheadline, weight: .semibold))
        .foregroundStyle(Theme.t3)
        .help(L("设置"))
    }
}

// MARK: - Peers

/// One peer: its key's start and end, its allowed addresses in grey; at the right where it
/// is, its last handshake and its traffic, as many as fit.
public struct WireGuardPeerLine: View {
    let peer: WireGuardView.Peer
    @ScaledMetric(relativeTo: .subheadline) private var symbolWidth: CGFloat = 22
    @Environment(\.dynamicTypeSize) private var typeSize

    public init(peer: WireGuardView.Peer) { self.peer = peer }

    public var body: some View {
        let p = peer
        HStack(alignment: typeSize.isAccessibilitySize ? .top : .center, spacing: 10) {
            Image(systemName: "server.rack").font(.overview(14, .subheadline)).foregroundStyle(Theme.t3).frame(width: symbolWidth)
            TypeStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(WireGuardKey.short(p.publicKey)).font(.overview(13, .subheadline, weight: .medium).monospaced()).foregroundStyle(Theme.t1)
                        .lineLimit(1)
                    Text(p.allowedIPs.joined(separator: ", ")).font(.overview(11.5, .footnote).monospacedDigit()).foregroundStyle(Theme.t3)
                        .lineLimit(HomeMetrics.compact ? 2 : 1)
                }
                .givesWay()
                Spacer(minLength: 8)
                // Narrow, the endpoint goes first, then the traffic; the handshake stays.
                Group {
                    if HomeMetrics.compact {
                        handshake(p).fixedSize()
                    } else {
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: 10) { endpoint(p); handshake(p); traffic(p) }
                            HStack(spacing: 10) { handshake(p); traffic(p) }
                            handshake(p)
                        }
                    }
                }
                .font(.overview(12.5, .subheadline).monospacedDigit())
            }
        }
        .padding(.vertical, 3)
        .opacity(p.online == true ? 1 : 0.5)
    }

    private func endpoint(_ p: WireGuardView.Peer) -> some View {
        Text(p.endpoint ?? L("等对端连过来")).foregroundStyle(p.endpoint == nil ? Theme.t4 : Theme.t2)
            .lineLimit(1)
            .frame(minWidth: 120, alignment: .trailing)
    }

    private func handshake(_ p: WireGuardView.Peer) -> some View {
        Text(p.lastHandshakeMs.map { Format.ago($0, now: Date()) } ?? "—").foregroundStyle(Theme.t4)
            .frame(width: HomeMetrics.compact ? nil : 72, alignment: .trailing)
            .help(L("最近一次握手"))
    }

    private func traffic(_ p: WireGuardView.Peer) -> some View {
        Text(trafficText(p)).foregroundStyle(Theme.t4)
            .lineLimit(1)
            .frame(width: 160, alignment: .trailing)
            .help(L("收 / 发"))
    }

    private func trafficText(_ p: WireGuardView.Peer) -> String {
        guard let r = p.received, let s = p.sent else { return "—" }
        return "↓ \(Format.bytes(Double(r))) ↑ \(Format.bytes(Double(s)))"
    }
}

/// A peer's details: its key, where it is and what it is let through, then its state.
/// Docked or floating on the Mac, with a close button; a page of its own on a phone.
public struct WireGuardPeerDetail: View {
    let model: WireGuardModel
    let peer: WireGuardView.Peer

    public init(model: WireGuardModel, peer: WireGuardView.Peer) {
        self.model = model
        self.peer = peer
    }

    public var body: some View {
        let p = peer
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                HStack(alignment: .top, spacing: 12) {
                    DetailSymbol(name: "server.rack")
                    VStack(alignment: .leading, spacing: 3) {
                        Text(WireGuardKey.short(p.publicKey)).font(.overview(17, .headline, weight: .semibold).monospaced())
                        Text(p.endpoint ?? L("等对端连过来")).font(.overview(12, .footnote)).foregroundStyle(Theme.t3)
                    }
                    Spacer(minLength: 4)
                    if !HomeMetrics.compact { CloseButton { model.selection = nil } }
                }
                DetailSection(L("对端")) {
                    DetailRow(L("公钥")) { CopyText(text: p.publicKey).lineLimit(1).truncationMode(.middle) }
                    if let e = p.endpoint { DetailRow(TextTable.text(.objectKind, "endpoint")) { CopyText(text: e) } }
                    DetailRow(L("预共享密钥")) { Text(p.hasPreSharedKey ? L("有") : L("无")) }
                    DetailRow(L("保活")) { Text(p.keepalive.map { L("每 %@ 秒", $0) } ?? L("不发")) }
                    if let r = p.reserved { DetailRow(L("保留字节")) { Text(NodeDetail.text(r)) } }
                }
                DetailSection(L("允许的地址")) {
                    ForEach(p.allowedIPs, id: \.self) { a in
                        Text(a).font(.overview(12.5, .subheadline).monospacedDigit()).textSelection(.enabled)
                    }
                }
                DetailSection(L("状态")) {
                    DetailRow(L("连接")) {
                        switch p.online {
                        case true?: Text(L("在线")).foregroundStyle(Theme.ok)
                        case false?: Text(L("离线")).foregroundStyle(Theme.t3)
                        case nil: Text("—")
                        }
                    }
                    DetailRow(L("最近握手")) { Text(p.lastHandshakeMs.map { Format.ago($0, now: Date()) } ?? "—") }
                    DetailRow(L("收")) { Text(p.received.map { Format.bytes(Double($0)) } ?? "—") }
                    DetailRow(L("发")) { Text(p.sent.map { Format.bytes(Double($0)) } ?? "—") }
                }
            }
            .padding(18)
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
        }
    }
}
