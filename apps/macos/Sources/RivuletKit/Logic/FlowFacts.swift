import Foundation
import RivuletControl

/// One connection's details as the insight page shows them (`detail.tpl.html`): a header,
/// then blocks whose title line gives the block's conclusion. A row the kernel gave no
/// value for is left out; a block left without rows or conclusion is left out.
public enum FlowFacts {
    public enum Tone: Equatable, Sendable {
        case plain
        /// The longest stage.
        case top
        /// Slower than the reference's P90, or a path ratio past its mark.
        case warn
        /// Where it failed.
        case bad
    }

    /// A number and its unit apart: `238` `ms`, `54` `MB`; `unit` is empty for words.
    public struct Figure: Equatable, Sendable {
        public var value: String
        public var unit: String

        public init(_ value: String, _ unit: String = "") {
            self.value = value
            self.unit = unit
        }

        public var text: String { unit.isEmpty ? value : "\(value) \(unit)" }
    }

    public enum Value: Equatable, Sendable {
        case text(String)
        /// A machine value in a fixed-width face: an address.
        case mono(String)
        /// A long path: its short name, copied and opened in full.
        case path(short: String, full: String)
        /// Words then a machine value after them: `TUN` `[fd00::7]:52256`.
        case labelled(String, mono: String)
    }

    public struct Row: Equatable, Sendable {
        public var key: String
        /// A mark after the key: `估算`.
        public var mark: String?
        /// The usual value, set dim before the value: `平时 190 ms`.
        public var usual: String?
        public var value: Value
        public var tone: Tone

        public init(_ key: String, mark: String? = nil, usual: String? = nil, _ value: Value, tone: Tone = .plain) {
            self.key = key
            self.mark = mark
            self.usual = usual
            self.value = value
            self.tone = tone
        }
    }

    /// A block's conclusion: a figure, a name, or a name with a small figure after it
    /// (`Spotify Helper` `3057`).
    public enum Summary: Equatable, Sendable {
        case figure(Figure)
        case name(String)
        case named(String, small: String)
    }

    public struct Section: Equatable, Sendable, Identifiable {
        public var title: String
        public var summary: Summary?
        public var tone: Tone
        public var rows: [Row]

        public var id: String { title }
    }

    public enum State: Equatable, Sendable {
        case active, ended, failed, rejected, fellBack

        public var title: String {
            switch self {
            case .active: "活动"
            case .ended: "已结束"
            case .failed: "失败"
            case .rejected: "拦截"
            case .fellBack: InsightConnections.fallback
            }
        }
    }

    public struct Header: Equatable, Sendable {
        /// Who started it; nil when the kernel did not say.
        public var from: String?
        /// An unknown process: set dim.
        public var fromUnknown: Bool
        public var title: String
        public var state: State
        /// Where it failed, in words, and the kernel's own words after it.
        public var failure: (words: String, raw: String?)?
        /// Down, up, peak and current, `nil` for none.
        public var down: Figure?
        public var up: Figure?
        public var peak: Figure?
        public var current: Figure?

        public static func == (a: Header, b: Header) -> Bool {
            a.from == b.from && a.fromUnknown == b.fromUnknown && a.title == b.title && a.state == b.state
                && a.failure?.words == b.failure?.words && a.failure?.raw == b.failure?.raw
                && a.down == b.down && a.up == b.up && a.peak == b.peak && a.current == b.current
        }
    }

    public struct Sheet: Equatable, Sendable {
        public var header: Header
        public var sections: [Section]
    }

    /// What the sheet is read against.
    public struct Context: Sendable {
        /// The way out's role (direct, a node, an endpoint).
        public var role: Catalog.Role?
        /// The way out's figures, for its usual node round trip or connect time.
        public var outbound: InsightOutbound?
        /// The origin's name, as the list says it.
        public var from: String?
        /// The rule it took, as the rules page names it.
        public var rule: String?
        public var now: Date

        public init(role: Catalog.Role? = nil, outbound: InsightOutbound? = nil, from: String? = nil, rule: String? = nil, now: Date = Date()) {
            self.role = role
            self.outbound = outbound
            self.from = from
            self.rule = rule
            self.now = now
        }
    }

    public static func sheet(_ r: FlowRow, _ c: Context) -> Sheet {
        let direct = c.role == .direct
        var sections: [Section] = []
        if r.kind != .rejected, let s = firstByte(r, c, direct: direct) { sections.append(s) }
        sections.append(exit(r, c, direct: direct))
        if let s = path(r) { sections.append(s) }
        sections.append(origin(r, c))
        sections.append(target(r, direct: direct))
        if let s = time(r, c) { sections.append(s) }
        return Sheet(header: header(r, c, direct: direct), sections: sections.filter { $0.summary != nil || !$0.rows.isEmpty })
    }

    // MARK: Header

    public static func state(_ r: FlowRow) -> State {
        switch r.kind {
        case .active: .active
        case .rejected: r.fellBack ? .fellBack : .rejected
        case .ended: InsightConnections.blocked(r) ? .rejected : InsightConnections.failed(r) ? .failed : .ended
        }
    }

    static func header(_ r: FlowRow, _ c: Context, direct: Bool) -> Header {
        let s = state(r)
        var h = Header(
            from: r.origin?.kind == .local ? nil : c.from ?? r.origin.map { InsightConnections.name($0) }, fromUnknown: r.origin?.kind == .system && r.origin?.key == "unknown",
            title: r.target.map(InsightConnections.name) ?? r.host, state: s)
        switch s {
        case .failed:
            h.failure = (failureWords(r, direct: direct), raw(r))
        case .rejected, .fellBack:
            h.failure = (r.ending ?? "拦截", nil)
        case .active, .ended:
            h.down = bytes(r.downloaded)
            h.up = bytes(r.uploaded)
            h.peak = peak(r).map(rate)
            if r.kind == .active {
                let now = max(r.downRate, r.upRate)
                h.current = now > 0 ? rate(Double(now)) : Figure("空闲")
            }
        }
        return h
    }

    /// Where it failed: `节点连网站时断开`; the failure's own word when the kernel gave no
    /// stage.
    package static func failureWords(_ r: FlowRow, direct: Bool) -> String {
        switch r.timing?.failedStage {
        case .resolve?: return "解析时失败"
        case .connect?: return direct ? "连网站时失败" : "连节点时失败"
        case .tls?: return "和节点握手时失败"
        case .confirm?: return direct ? "没有回应就断开" : "节点连网站时断开"
        case .transfer?: return "传输中断开"
        case .unknown(let v)?: return v
        case nil:
            let error = r.endError?.lowercased() ?? ""
            let app = r.endPeer.map { $0 == "app" } ?? error.hasPrefix("app ")
            let remote = r.endPeer.map { $0 == "remote" } ?? error.hasPrefix("remote ")
            let reset = r.endIO.map { $0 == "connection reset" } ?? error.contains("connection reset")
            if app { return reset ? "应用侧重置" : "应用侧中断" }
            if remote && reset { return "远端重置" }
            if let failure = r.failure, failure != "失败" { return failure }
            return remote ? "远端中断" : "失败"
        }
    }

    /// Prefer the reason code. Older kernels only gave the side and error (`网站一侧中断 · connection aborted`).
    static func raw(_ r: FlowRow) -> String? {
        if r.endCode != nil, let ending = r.ending { return ending }
        guard let e = r.endError, !e.isEmpty else { return r.ending }
        // `remote download: connection aborted`
        let parts = e.split(separator: ":", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
        guard parts.count == 2 else { return e }
        let side: String? =
            if parts[0].hasPrefix("remote") { "对方一侧中断" } else if parts[0].hasPrefix("app") { "App 一侧中断" } else { nil }
        return side.map { "\($0) · \(parts[1])" } ?? e
    }

    /// The fastest second, from the rate curve or the transfer's own peak, in bytes per
    /// second.
    static func peak(_ r: FlowRow) -> Double? {
        if let curve = r.detail?.rate, curve.stepMs > 0 {
            let per = 1000 / Double(curve.stepMs)
            let down = curve.down.max() ?? 0, up = curve.up.max() ?? 0
            let top = Double(max(down, up)) * per
            if top > 0 { return top }
        }
        let bits = max(r.transfer?.down?.peakBps ?? 0, r.transfer?.up?.peakBps ?? 0)
        return bits > 0 ? Double(bits) / 8 : nil
    }

    static func bytes(_ v: UInt64) -> Figure {
        let (n, u) = Format.splitBytes(Double(v))
        return Figure(n, u)
    }

    static func rate(_ v: Double) -> Figure {
        let (n, u) = Format.splitRate(v)
        return Figure(n, u)
    }

    /// `238` `ms`, `8.4` `ms`.
    public static func ms(_ v: Double) -> Figure {
        let text = Format.ms(v)
        guard let space = text.lastIndex(of: " ") else { return Figure(text) }
        return Figure(String(text[..<space]), String(text[text.index(after: space)...]))
    }

    // MARK: 首字节

    /// The part of the wait that is the app's own: connected, and nothing asked for yet.
    package static let awaitsApp = "等待 App"

    static func firstByte(_ r: FlowRow, _ c: Context, direct: Bool) -> Section? {
        guard let t = r.timing else { return nil }
        let failedAt = t.failedStage
        var rows: [(Row, Double?)] = []
        func usual(_ stage: InsightOutboundStage?) -> (String?, Double?) {
            guard let ref = stage?.reference else { return (nil, nil) }
            return (ref.medianMs.map { "平时 " + Format.ms($0) }, ref.p90Ms)
        }
        func add(_ key: String, mark: String? = nil, _ v: Double?, ref: (String?, Double?) = (nil, nil), failedHere: Bool = false) {
            if failedHere {
                rows.append((Row(key, mark: mark, .text(v == nil ? "断开" : Format.ms(v!)), tone: .bad), nil))
                return
            }
            guard let v else { return }
            let slow = ref.1.map { v > $0 } ?? false
            rows.append((Row(key, mark: mark, usual: ref.0, .text(Format.ms(v)), tone: slow ? .warn : .plain), v))
        }
        // They follow one another and add up to it.
        let wait = t.wait
        add("匹配规则", wait?.routingMs)
        add(InsightLeg.dns.title, wait?.dnsMs, failedHere: failedAt == .resolve)
        add(InsightLeg.node.title, wait?.nodeMs, failedHere: !direct && (failedAt == .connect || failedAt == .tls))
        add(InsightLeg.site.title, mark: !direct && t.siteEstimated == true ? "估算" : nil, wait?.siteMs,
            ref: direct ? usual(c.outbound?.connect) : (nil, nil), failedHere: failedAt == (direct ? .connect : .confirm))
        add(InsightLeg.processing.title, wait?.processingMs, failedHere: direct && failedAt == .confirm)
        add(awaitsApp, wait?.appMs)
        guard !rows.isEmpty || t.firstDownloadMs != nil else { return nil }
        let longest = rows.compactMap(\.1).max()
        var out = rows.map(\.0)
        if rows.count > 1, let longest {
            for (i, row) in rows.enumerated() where row.1 == longest && out[i].tone == .plain {
                out[i].tone = .top
                break
            }
        }
        let summary: Summary = .figure(t.firstDownloadMs.map(ms) ?? Figure("—"))
        return Section(title: "首字节", summary: summary, tone: out.contains { $0.tone == .warn } ? .warn : .plain, rows: out)
    }

    // MARK: 出口

    static func exit(_ r: FlowRow, _ c: Context, direct: Bool) -> Section {
        var rows: [Row] = []
        var rule = c.rule ?? r.rule
        if let g = r.selectors.first { rule += " › " + g.group }
        if !rule.isEmpty { rows.append(Row(TextTable.text(.word, "mode.rule"), .text(rule))) }
        let name: String
        if !r.hasExit || c.role == .block {
            name = "拦截"
        } else if direct {
            name = TextTable.text(.word, "mode.direct")
        } else {
            name = r.outbound
            if let remote = r.detail?.remote { rows.append(Row("节点地址", .mono(remote))) }
            let mode = r.timing.map { $0.reused == true ? "复用" : "新建" }
            if let s = r.detail?.session {
                let prefix = mode.map { $0 + " · " } ?? ""
                rows.append(Row("会话", .text("\(prefix)同时 \(s.flows) 条 · \(shortClock(s.establishedMs)) 建立")))
            } else if let mode {
                rows.append(Row("会话", .text(mode)))
            }
            if let rtt = r.timing?.nodeRttMs {
                let usual = c.outbound?.nodeRtt?.reference
                rows.append(Row("往返", usual: usual?.medianMs.map { "平时 " + Format.ms($0) }, .text(Format.ms(rtt)),
                                tone: usual?.p90Ms.map { rtt > $0 } == true ? .warn : .plain))
            }
        }
        return Section(title: "出口", summary: name.isEmpty ? nil : .name(name), tone: rows.contains { $0.tone == .warn } ? .warn : .plain, rows: rows)
    }

    // MARK: 链路

    /// The mark past which the retransmitted share is set amber.
    public static let retransmitMark = 0.02
    /// The same for the out-of-order share (one loss puts several segments out of order).
    public static let outOfOrderMark = 0.05

    static func path(_ r: FlowRow) -> Section? {
        guard let p = r.transfer?.path else { return nil }
        var rows: [Row] = []
        var queue = p.queueMs
        if queue == nil, let rtt = p.rttMs, let base = p.baseRttMs { queue = max(0, rtt - base) }
        if let queue { rows.append(Row("排队", .text(queue < 1 ? "无" : Format.ms(queue)))) }
        var warn = false
        if let out = p.outSegments, out > 0, let re = p.outRetransmitted {
            let share = Double(re) / Double(out)
            warn = warn || share > retransmitMark
            rows.append(Row("重传", .text(percent(share)), tone: share > retransmitMark ? .warn : .plain))
        }
        if let inn = p.inSegments, inn > 0, let ooo = p.inOutOfOrder {
            let share = Double(ooo) / Double(inn)
            warn = warn || share > outOfOrderMark
            rows.append(Row("乱序", .text(percent(share)), tone: share > outOfOrderMark ? .warn : .plain))
        }
        guard p.rttMs != nil || !rows.isEmpty else { return nil }
        return Section(title: "链路", summary: p.rttMs.map { .figure(ms($0)) }, tone: warn ? .warn : .plain, rows: rows)
    }

    static func percent(_ v: Double) -> String { String(format: "%.1f%%", v * 100) }

    // MARK: 来源

    static func origin(_ r: FlowRow, _ c: Context) -> Section {
        var rows: [Row] = []
        let from = c.from ?? r.origin.map { InsightConnections.name($0) }
        var summary: Summary?
        if let p = r.process, !p.isEmpty, p != from, p != r.origin?.key {
            summary = r.detail?.pid.map { .named(p, small: String($0)) } ?? .name(p)
        }
        if let path = r.detail?.processPath, !path.isEmpty { rows.append(Row("路径", .path(short: shortPath(path), full: path))) }
        if !r.inbound.isEmpty || !r.source.isEmpty {
            rows.append(Row("入口", .labelled(inboundName(r.inbound), mono: r.source)))
        }
        return Section(title: "来源", summary: summary, tone: .plain, rows: rows)
    }

    /// `Spotify.app` for a path inside an app bundle, else the file's name.
    public static func shortPath(_ path: String) -> String {
        let parts = path.split(separator: "/")
        if let app = parts.first(where: { $0.hasSuffix(".app") }) { return String(app) }
        return parts.last.map(String.init) ?? path
    }

    /// The inbound's tag, `TUN` for the system's tunnel.
    static func inboundName(_ tag: String) -> String {
        tag.lowercased().hasPrefix("tun") ? "TUN" : tag
    }

    // MARK: 目标

    static func target(_ r: FlowRow, direct: Bool) -> Section {
        var rows: [Row] = []
        let host = r.host
        let (destHost, port) = HostPort.split(r.destination)
        let titleIsAddress = isAddress(host)
        if direct, let remote = r.detail?.remote {
            let a = HostPort.split(remote).host
            if a != host { rows.append(Row("地址", .mono(a))) }
        } else if isAddress(destHost), destHost != host, r.domainSource != .fakeip {
            rows.append(Row("地址", .mono(destHost)))
        }
        if let port, !port.isEmpty { rows.append(Row("端口", .text("\(port) · \(r.network.rawValue.uppercased())"))) }
        if let h = handshake(r, host: host) { rows.append(Row(TextTable.text(.stage, "tls"), .text(h))) }
        if let d = domainSource(r) { rows.append(Row("域名来自", .text(d))) }
        let shown = titleIsAddress ? (r.target.map(InsightConnections.name) ?? host) : host
        return Section(title: "目标", summary: .name(shown), tone: .plain, rows: rows)
    }

    static func isAddress(_ s: String) -> Bool {
        !s.isEmpty && s.allSatisfy { $0.isHexDigit || $0 == "." || $0 == ":" } && (s.contains(".") || s.contains(":"))
            && s.contains(where: \.isNumber)
    }

    /// `TLS · h2, http/1.1`; the server name only when it differs from the host. Nothing
    /// when it would only repeat that the name came from the TLS handshake.
    static func handshake(_ r: FlowRow, host: String) -> String? {
        guard let h = r.detail?.handshake else { return nil }
        var parts: [String] = []
        if let sni = h.sni {
            parts.append(h.quic == true ? "QUIC" : "TLS")
            if sni != host { parts.append(sni) }
        } else if let http = h.host {
            parts.append("HTTP")
            if http != host { parts.append(http) }
        }
        if let alpn = h.alpn, !alpn.isEmpty { parts.append(alpn.joined(separator: ", ")) }
        if parts.count == 1 && r.domainSource == .sniff { return nil }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// Where the name came from: `FakeIP 反查 · 14:22:50 A`, `TLS 嗅探`.
    static func domainSource(_ r: FlowRow) -> String? {
        guard r.domain != nil, let s = r.domainSource else { return nil }
        switch s {
        case .request: return "请求自带"
        case .fakeip:
            guard let q = r.detail?.dns?.fakeip else { return "FakeIP 反查" }
            return "FakeIP 反查 · \(Format.clock(q.queriedMs)) \(q.queryType)"
        case .reverse: return "DNS 反查"
        case .sniff:
            if r.detail?.handshake?.quic == true { return "QUIC 嗅探" }
            if r.detail?.handshake?.sni != nil || r.sniff?.protocol?.lowercased() == "tls" { return "TLS 嗅探" }
            if r.detail?.handshake?.host != nil || r.sniff?.protocol?.lowercased() == "http" { return "HTTP 嗅探" }
            return "首包嗅探"
        case .unknown(let v): return v
        }
    }

    // MARK: 时间

    static func time(_ r: FlowRow, _ c: Context) -> Section? {
        guard r.startedMs > 0 || r.endedMs != nil else { return nil }
        var rows: [Row] = []
        if r.kind == .rejected {
            if let at = r.endedMs ?? (r.startedMs > 0 ? r.startedMs : nil) { rows.append(Row("时刻", .text(Format.clock(at)))) }
            return Section(title: "时间", summary: nil, tone: .plain, rows: rows)
        }
        rows.append(Row("开始", .text(Format.clock(r.startedMs))))
        let failed = state(r) == .failed
        if r.kind == .ended, !failed, let end = r.endedMs { rows.append(Row("结束", .text(Format.clock(end)))) }
        if let by = r.detail?.closedBy { rows.append(Row("断开方", .text(closedBy(by)))) }
        if let reason = r.detail?.droppedReason, let words = ReasonText.phrase(reason.code, reason.params) {
            rows.append(Row("断开原因", .text(words)))
        } else if let raw = r.detail?.dropped {
            rows.append(Row("原始原因", .text(raw)))
        }
        let end = r.endedMs ?? UInt64(max(0, c.now.timeIntervalSince1970 * 1000))
        let length = end > r.startedMs ? end - r.startedMs : 0
        return Section(title: "时间", summary: .figure(duration(length)), tone: .plain, rows: rows)
    }

    /// `17 分 17 秒` as a figure whose units are set small: the whole string, units inline.
    public static func duration(_ ms: UInt64) -> Figure {
        if ms < 1000 { return self.ms(Double(ms)) }
        let s = Double(ms) / 1000
        if s < 9.95 { return Figure(String(format: "%.1f", s), "秒") }
        let whole = Int(s.rounded())
        if whole < 60 { return Figure("\(whole)", "秒") }
        if whole < 3600 { return Figure("\(whole / 60) 分 \(whole % 60)", "秒") }
        return Figure("\(whole / 3600) 小时 \(whole % 3600 / 60)", "分")
    }

    static func closedBy(_ c: ClosedBy) -> String {
        switch c {
        case .client: "App 先关"
        case .remote: "对方先关"
        case .idle: TextTable.text(.reason, "flow.idle_timeout")
        case .error: "出错"
        case .kernel: "Rivulet 关闭"
        case .unknown(let v): v
        }
    }

    static func shortClock(_ ms: UInt64) -> String {
        String(Format.clock(ms).prefix(5))
    }
}
