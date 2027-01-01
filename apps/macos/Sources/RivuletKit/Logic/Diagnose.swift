import Foundation
import RivuletControl

/// How the diagnose page shows `diagnose.run`: the kernel runs the steps; this only puts
/// each step's result into a row of words and figures.
public struct DiagnoseRow: Identifiable, Equatable, Sendable {
    public enum Step: String, CaseIterable, Sendable {
        case capture, dns, route, probe, events

        public var title: String {
            switch self {
            case .capture: L("接管")
            case .dns: "DNS"
            case .route: L("路由")
            case .probe: L("试连")
            case .events: L("事件")
            }
        }
    }

    public enum State: Equatable, Sendable {
        case ok, warning, failed, skipped
    }

    public var step: Step
    public var state: State
    /// The key value on the row: `93.184.215.14 · hosts:12`, `#3 example sites → proxy`.
    public var value: String
    public var elapsedMs: UInt64
    /// The same in microseconds, when the kernel reports them.
    public var elapsedUs: UInt64?
    /// Label and value pairs shown when the row is expanded.
    public var details: [Detail]
    public var id: Step { step }

    /// `1.8 ms`, `412 ms`.
    public var elapsed: String { Format.ms(us: elapsedUs, ms: elapsedMs) }

    public struct Detail: Equatable, Sendable, Identifiable {
        public var label: String
        public var value: String
        /// The kernel's English words, for the tooltip.
        public var help: String?
        public var id: String { label + value }

        public init(label: String, value: String, help: String? = nil) {
            self.label = label
            self.value = value
            self.help = help
        }
    }

    public static func rows(_ d: Diagnosis) -> [DiagnoseRow] {
        let failures = [d.capture.failure, d.dns.failure, d.route.failure, d.probe.failure, d.events.failure]
        var rows = [capture(d.capture), dns(d.dns), route(d.route), probe(d.probe, network: d.network), events(d.events)]
        // A failed step without a result to show leads with why it failed.
        for i in rows.indices {
            if let f = failures[i], ["—", TextTable.text(.reason, "dns.no_addresses"), L("未连上")].contains(rows[i].value) {
                rows[i].value = ReasonText.text(f.code, f.params, message: failureLabel(f.class))
            }
        }
        return rows
    }

    static func state(failure: DiagnoseFailure?, skipped: String?) -> State {
        if failure != nil { return .failed }
        if skipped != nil { return .skipped }
        return .ok
    }

    /// The failure, why the step was skipped (`code` and `params` are the skip's), and the
    /// kernel's assumptions.
    static func common(
        _ assumptions: [String], details: [DiagnoseAssumption]? = nil, failure: DiagnoseFailure?, skipped: String?,
        code: ReasonCode?, params: [String: JSONValue]?
    ) -> [Detail] {
        var out: [Detail] = []
        if let failure { out.append(Detail(label: failureLabel(failure.class), value: failure.reasonText, help: failure.reasonHelp)) }
        if let skipped {
            let text = ReasonText.text(code, params, message: skipped)
            out.append(Detail(label: L("跳过"), value: text, help: text == skipped ? nil : skipped))
        }
        if let details, !details.isEmpty {
            for d in details {
                let text = ReasonText.text(d.code, d.params, message: d.message)
                out.append(Detail(label: L("前提"), value: text, help: text == d.message ? nil : d.message))
            }
        } else {
            // Kernels older than the coded assumptions only send the English words.
            for a in assumptions { out.append(Detail(label: L("前提"), value: a)) }
        }
        return out
    }

    static func capture(_ s: DiagnoseStep) -> DiagnoseRow {
        var details: [Detail] = []
        var value = "—"
        var state = state(failure: s.failure, skipped: s.skipped)
        if let c = s.result {
            let desired = CaptureLook.label(c.desired)
            if c.standby {
                value = L("待机")
            } else if c.actual.systemProxy == c.desired.systemProxy && c.actual.tun == c.desired.tun {
                value = desired
            } else {
                let look = CaptureLook(c)
                value = "\(desired) · \(look.tag ?? L("不一致"))"
                // A mismatch is worth a look; it does not stop the other steps.
                if state == .ok { state = .warning }
            }
            details.append(Detail(label: L("想要"), value: desired + (c.desired.inbound.map { " · \($0)" } ?? "")))
            details.append(Detail(label: L("实际"), value: CaptureLook.label(c.actual) ?? L("无法读取")))
            if let tun = c.tun {
                if let wake = tun.wakeDns { details.append(Detail(label: L("唤醒后 DNS"), value: ReasonText.text(wake.code, wake.params, message: wake.code.rawValue))) }
                details.append(Detail(label: L("网卡"), value: "\(tun.interface) · \(tun.interfacePresent == true ? L("在") : L("缺失"))"))
                if let missing = tun.routesMissing, !missing.isEmpty {
                    details.append(Detail(label: L("缺少路由"), value: missing.joined(separator: L("、"))))
                }
            }
            if let http = c.systemProxy?.http, http.enabled {
                details.append(Detail(label: TextTable.text(.word, "capture_way.system_proxy"), value: "\(http.host ?? "—"):\(http.port.map(String.init) ?? "—")"))
            }
            if c.code != nil || c.reason != nil { details.append(Detail(label: L("原因"), value: c.reasonText, help: c.reasonHelp)) }
        }
        details += common(s.assumptions, details: s.assumptionDetails, failure: s.failure, skipped: s.skipped, code: s.code, params: s.params)
        return DiagnoseRow(step: .capture, state: state, value: value, elapsedMs: s.elapsedMs, elapsedUs: s.elapsedUs, details: details)
    }

    static func dns(_ s: DiagnoseStep2) -> DiagnoseRow {
        var details: [Detail] = []
        var value = s.skipped == nil ? "—" : L("跳过")
        if let r = s.result {
            let first = r.addresses.prefix(2).joined(separator: L("、"))
            let more = r.addresses.count > 2 ? L(" 等 %@ 个", r.addresses.count) : ""
            let source = r.queries.first { !$0.addresses.isEmpty }.map(Self.answerSource)
            value = r.addresses.isEmpty ? TextTable.text(.reason, "dns.no_addresses") : first + more + (source.map { " · \($0)" } ?? "")
            for q in r.queries {
                var parts: [String] = []
                // A failed query says why at the end instead of `没有地址`.
                if !q.addresses.isEmpty {
                    parts.append(q.addresses.joined(separator: L("、")))
                } else if let rcode = q.rcode {
                    parts.append(rcode)
                } else if q.failure == nil {
                    parts.append(TextTable.text(.reason, "dns.no_addresses"))
                }
                parts.append(answerSource(q))
                if let cache = q.cache { parts.append(cacheLabel(cache)) }
                if let f = q.failure { parts.append(f.reasonText) }
                details.append(Detail(label: q.queryType, value: parts.joined(separator: " · ")))
            }
        }
        details += common(s.assumptions, details: s.assumptionDetails, failure: s.failure, skipped: s.skipped, code: s.code, params: s.params)
        return DiagnoseRow(
            step: .dns, state: state(failure: s.failure, skipped: s.skipped), value: value, elapsedMs: s.elapsedMs, elapsedUs: s.elapsedUs, details: details)
    }

    /// Where an answer came from: `hosts:12`, `dns.hosts`, the server (and the member of a
    /// server group that answered).
    static func answerSource(_ q: DiagnoseDnsQuery) -> String {
        if let h = q.hosts, h != .null {
            if let lines = h["lines"]?.arrayValue, !lines.isEmpty {
                return "hosts:" + lines.compactMap { if case .number(let n) = $0 { String(Int(n)) } else { nil } }.joined(separator: ",")
            }
            return h["source"]?.stringValue ?? "hosts"
        }
        let server = q.server ?? "—"
        if let a = q.answerServer, a != server { return "\(server) › \(a)" }
        return server
    }

    static func cacheLabel(_ c: DiagnoseDnsCache) -> String {
        switch c {
        case .hit: L("缓存")
        case .miss: L("查询")
        case .stale: L("过期缓存")
        case .merged: L("合并查询")
        case .unknown(let raw): raw
        }
    }

    static func route(_ s: DiagnoseStep3) -> DiagnoseRow {
        var details: [Detail] = []
        var value = "—"
        if let r = s.result {
            let rule = r.rule.map { i in "#\(i + 1)" + (r.ruleName.map { " \($0)" } ?? "") } ?? L("默认")
            // Worded as the connections page does: the groups by their page names, then the node.
            let chain = r.chain.isEmpty ? [r.outbound ?? "—"] : r.chain
            let target = r.reject != nil ? L("拦截") : chain.map(Labels.outbound).joined(separator: " → ")
            value = "\(rule) → \(target)"
            details.append(Detail(label: TextTable.text(.word, "mode.rule"), value: rule))
            if !r.chain.isEmpty { details.append(Detail(label: L("链路"), value: r.chain.map(Labels.outbound).joined(separator: " › "))) }
            if let o = r.outbound { details.append(Detail(label: L("出站"), value: o)) }
            if let reject = r.reject { details.append(Detail(label: L("拦截"), value: reject.rawValue)) }
        }
        details += common(s.assumptions, details: s.assumptionDetails, failure: s.failure, skipped: s.skipped, code: s.code, params: s.params)
        return DiagnoseRow(
            step: .route, state: state(failure: s.failure, skipped: s.skipped), value: value, elapsedMs: s.elapsedMs, elapsedUs: s.elapsedUs, details: details)
    }

    static func probe(_ s: DiagnoseStep4, network: DiagnoseNetwork) -> DiagnoseRow {
        var details: [Detail] = []
        var value = s.skipped == nil ? "—" : L("跳过")
        if let p = s.result {
            if network == .udp {
                value = p.udpSupported == true ? L("支持 UDP") : p.udpSupported == false ? L("不支持 UDP") : "—"
            } else {
                // Reaching the address is not much when the handshake then failed.
                value = p.tcpConnected && s.failure == nil ? (p.tlsHandshake ? L("已连接 · TLS") : L("已连接")) : L("未连上")
            }
            if let seg = p.segments {
                for p in LatencyText.segments(seg) { details.append(Detail(label: p.label, value: Format.ms(us: p.us, ms: p.ms))) }
            }
        }
        details += common(s.assumptions, details: s.assumptionDetails, failure: s.failure, skipped: s.skipped, code: s.code, params: s.params)
        return DiagnoseRow(
            step: .probe, state: state(failure: s.failure, skipped: s.skipped), value: value, elapsedMs: s.elapsedMs, elapsedUs: s.elapsedUs, details: details)
    }

    static func events(_ s: DiagnoseStep5) -> DiagnoseRow {
        let list = s.result ?? []
        let problems = list.filter { $0.kind == .componentError || $0.kind == .dnsFailed }.count
        var state = state(failure: s.failure, skipped: s.skipped)
        if state == .ok && problems > 0 { state = .warning }
        let value = list.isEmpty ? L("无") : problems > 0 ? L("%@ 条 · %@ 条出错", list.count, problems) : L("%@ 条", list.count)
        return DiagnoseRow(
            step: .events, state: state, value: value, elapsedMs: s.elapsedMs, elapsedUs: s.elapsedUs,
            details: common(s.assumptions, details: s.assumptionDetails, failure: s.failure, skipped: s.skipped, code: s.code, params: s.params))
    }

    /// A failure's class in a word or two.
    public static func failureLabel(_ c: DiagnoseFailureClass) -> String {
        switch c {
        case .captureUnknown: TextTable.text(.reason, "capture.read_failed")
        case .captureMismatch: L("接管不一致")
        case .dns: TextTable.text(.reason, "latency.resolve")
        case .noAddresses: TextTable.text(.reason, "dns.no_addresses")
        case .timeout: TextTable.text(.word, "io_kind.timed out")
        case .rejected: L("被拦截")
        case .noRoute: TextTable.text(.reason, "route.no_route")
        case .outboundUnavailable: TextTable.text(.reason, "route.outbound_unavailable")
        case .unsupported: TextTable.text(.reason, "import.unsupported")
        case .connectNode: TextTable.text(.reason, "diagnose.connect_node")
        case .handshake: TextTable.text(.reason, "diagnose.handshake")
        case .connectTarget: TextTable.text(.reason, "diagnose.connect_target")
        case .unknown(let raw): raw
        }
    }
}

/// What a test found, in one line: whether the destination opens, how long that took and which
/// part of the way took the most.
package struct DiagnoseVerdict: Equatable, Sendable {
    package let state: DiagnoseRow.State
    package let text: String
    /// The way it went, with the time of each part.
    package let way: InsightSiteOutbound?

    package init(_ d: Diagnosis) {
        way = d.probe.result?.way
        if d.route.result?.reject != nil {
            (state, text) = (.failed, L("被拦截"))
        } else if let f = d.probe.failure ?? d.route.failure ?? (d.probe.skipped == nil ? nil : d.dns.failure) {
            let why = ReasonText.text(f.code, f.params, message: DiagnoseRow.failureLabel(f.class))
            (state, text) = (.failed, ReasonText.join(TextTable.text(.word, "probe.fails"), why))
        } else if d.network == .udp {
            let carried = d.probe.result?.udpSupported == true
            (state, text) = (carried ? .ok : .failed, carried ? L("支持 UDP") : L("不支持 UDP"))
        } else {
            let asked = d.probe.result?.tlsHandshake == true
            var parts = [TextTable.text(.word, asked ? "probe.opens" : "probe.connects")]
            if let ms = way?.response.nowMs { parts[0] += " " + Format.ms(ms) }
            if let slowest = way?.slowest { parts.append(TextTable.text(.word, "probe.slowest", ["leg": slowest.title])) }
            (state, text) = (.ok, parts.joined(separator: L("，")))
        }
    }
}

extension InsightSiteOutbound {
    /// The part that took the longest, when there is more than one.
    package var slowest: InsightLeg? {
        guard let segments, segments.count > 1 else { return nil }
        return segments.max { ($0.nowMs ?? 0) < ($1.nowMs ?? 0) }?.leg
    }
}

/// The timeline's filter: events grouped by what they are about.
public enum DiagnoseEventGroup: String, CaseIterable, Sendable {
    case network, capture, outbound, group, dns

    public var title: String {
        switch self {
        case .network: TextTable.text(.objectKind, "network")
        case .capture: L("接管")
        case .outbound: L("出站")
        case .group: L("组")
        case .dns: "DNS"
        }
    }

    public static func of(_ k: DiagnoseEventKind) -> DiagnoseEventGroup {
        if k == .captureChanged { return .capture }
        switch k {
        case .networkChanged: return .network
        case .selectorChanged, .groupSwitched: return .group
        case .dnsFailed: return .dns
        default: return .outbound
        }
    }

    /// `出错`, `重建`, `切换`.
    public static func label(_ k: DiagnoseEventKind) -> String {
        if k == .captureChanged { return TextTable.text(.reason, "capture.changed") }
        switch k {
        case .componentError: return L("出错")
        case .componentRebuilt: return L("重建")
        case .selectorChanged: return L("手动切换")
        case .groupSwitched: return L("自动切换")
        case .latencyTested: return TextTable.text(.word, "group_switch_reason.probe")
        case .dnsFailed: return TextTable.text(.reason, "latency.resolve")
        case .networkChanged: return L("网络变化")
        case .unknown(let raw): return raw
        }
    }

    /// An event's line: what it is about and the kernel's reason in words. A capture change
    /// reads as the capture switch does: `外部修改 · 想要 TUN · 实际 关`. An event without
    /// a code this version knows shows the kernel's message.
    public static func message(_ e: DiagnoseEvent) -> String {
        let why = e.code.flatMap { ReasonText.phrase($0, e.params ?? [:]) }
        let subject: String?
        switch e.kind {
        case .captureChanged:
            guard let c = e.capture else { return why ?? e.message }
            var parts = [L("想要 %@", CaptureLook.label(c.desired)), L("实际 %@", CaptureLook.label(c.actual) ?? L("无法读取"))]
            if e.code == .captureExternalChange { parts.insert(TextTable.text(.reason, "capture.external_change"), at: 0) }
            if e.code?.rawValue.hasPrefix("capture.dns_wake_") == true, let why { parts.insert(why, at: 0) }
            if let m = c.mismatch, let t = ReasonText.phrase(m.code, m.params) { parts.append(t) }
            return parts.joined(separator: " · ")
        case .dnsFailed:
            subject = e.domain ?? e.names.first
        case .selectorChanged:
            return e.names.count == 2 ? "\(e.names[0]) → \(e.names[1])" : e.message
        case .groupSwitched:
            // The group, then the member it left and the one it chose.
            subject = e.names.count == 3 ? "\(e.names[0]) · \(e.names[1]) → \(e.names[2])" : e.names.joined(separator: " · ")
        case .networkChanged:
            // No reason of its own: the label says it, the message is in the tooltip.
            return why ?? ""
        case .latencyTested where why == nil:
            // A result rather than a reason: `86 ms`.
            return ReasonText.join(e.names.first, e.message)
        default:
            subject = e.names.isEmpty ? nil : e.names.joined(separator: L("、"))
        }
        guard let why else { return e.message }
        return ReasonText.join(subject, why)
    }
}
