import RivuletControl
import RivuletKit
import SwiftUI

// Pieces of the Tailscale page both apps show.

extension TailscaleStatus {
    public var deviceFacts: [(String, String)] {
        var rows: [(String, String)] = []
        if let suffix = magicDnsSuffix { rows.append(("MagicDNS", suffix)) }
        if let files = taildrop { rows.append((L("文件"), TailscaleText.taildrop(files))) }
        if let exit = exitNode, exitNodeOff != true { rows.append((L("本地网络"), exit.allowLanAccess ? TextTable.text(.word, "mode.direct") : L("经出口节点"))) }
        if let m = portMapping { rows.append((L("端口映射"), ExitNodeText.portMapping(m))) }
        if let relay = homeRelayName ?? homeRelay { rows.append((L("主中继"), relay)) }
        if let user = node?.user { rows.append((L("账号"), user)) }
        if let exp = node?.keyExpiryMs { rows.append((L("密钥到期"), Format.date(exp))) }
        if let wake = wakeRelay { rows.append((L("唤醒后"), ReasonText.text(wake.code, wake.params, message: wake.code.rawValue))) }
        return rows
    }

    /// The state's colour: running green, waiting amber.
    public var tone: Color {
        switch state {
        case .running: Theme.ok
        case .needsLogin, .needsApproval, .starting: Theme.temporary
        case .unknown: Theme.t4
        }
    }
}

extension PeerPing {
    public var isFailure: Bool {
        switch state { case .failed, .noReply: true; default: false }
    }

    /// Tooltip: when, and the address the answer came from.
    public func detail(now: Date) -> String {
        var s = L("%@（%@）", Format.clock(atMs), Format.ago(atMs, now: now))
        if case .answered(let r) = state {
            s += "\n\(r.peer)  \(r.ip)"
            if let d = r.directAddress { s += L("\n直连端点 %@", d) }
        }
        return s
    }
}

extension TailscalePeer: Identifiable {}

/// The latest transfer to a device: its progress, or how it ended.
public struct TransferCell: View {
    let store: KernelStore
    let peer: TailscalePeer

    let endpoint: String

    public init(store: KernelStore, peer: TailscalePeer, endpoint: String) {
        self.endpoint = endpoint
        self.store = store
        self.peer = peer
    }

    public var body: some View {
        if let t = store.transfer(to: peer, endpoint: endpoint) {
            HStack(spacing: 6) {
                if t.state == .sending {
                    ProgressView(value: t.size == 0 ? 1 : Double(t.sent) / Double(t.size))
                        .progressViewStyle(.linear)
                        .frame(width: 44)
                }
                Text(Taildrop.progressText(t))
                    .foregroundStyle(t.state == .failed ? Theme.danger : .secondary)
                    .lineLimit(1)
            }
            .help(
                t.error == nil
                    ? "\(t.name)  \(Format.bytes(Double(t.sent))) / \(Format.bytes(Double(t.size)))"
                    : [L("%@：%@", t.name, t.reasonText), t.reasonHelp].compactMap { $0 }.joined(separator: "\n"))
        } else {
            Text(peer.taildropTarget == true ? L("可发送") : "—").foregroundStyle(.tertiary)
        }
    }
}


extension View {
    /// A button inside a form row: on iOS a row with buttons of the default style runs
    /// all of them on a tap, so each one is borderless there; macOS keeps its look.
    public func inlineButton() -> some View {
        #if os(iOS)
        buttonStyle(.borderless)
        #else
        self
        #endif
    }
}
