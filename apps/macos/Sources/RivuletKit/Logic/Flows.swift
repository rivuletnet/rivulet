import Foundation
import RivuletControl

extension ProtocolObservation {
    public var label: String { L("%@ · %@ 毫秒", self.protocol?.uppercased() ?? L("未识别"), elapsedMs) }
}

/// One line of the connections page, built from whichever record the kernel gave: an
/// active `Flow`, a `FlowEnd` (with the flow it ended), or a `FlowRejection`.
public struct FlowRow: Equatable, Sendable {
    public enum Kind: Equatable, Sendable { case active, ended, rejected }

    public var record: FlowRecord { FlowRecord(self).active }
    public var id: UInt64
    public var kind: Kind
    public var startedMs: UInt64
    public var endedMs: UInt64?
    // What a second of traffic changes.
    public var downRate: UInt64 = 0
    public var upRate: UInt64 = 0
    public var downloaded: UInt64 = 0
    public var uploaded: UInt64 = 0
    /// The rest, which a list of thousands keeps once.
    private var facts: Shared<Facts>
    /// What its ends are called, once a list named them.
    @MainActor var names: LinkNames? {
        get { facts.derived as? LinkNames }
        nonmutating set { facts.derived = newValue }
    }

    private struct Facts: Equatable, Sendable {
        var destination: String
        var domain: String?
        /// The domain's registrable domain, as the kernel gives it (public suffix list).
        var registrable: String?
        var domainSource: DomainSource?
        var sniff: ProtocolObservation?
        var process: String?
        var recordedApp: String?
        /// The historical service ID, and the network it was admitted on.
        var service: String?
        var networkId: String?
        var network: Network
        var inbound: String
        var source: String
        var outbound: String
        /// The route's reason as the kernel words it (`rule 4 (AI 服务)`), or the rejection's.
        var reason: String
        var selectors: [SelectorChoice]
        var generation: UInt64 = 0
        var session = 0
        var provisional = false
        var state: FlowState = .established
        /// Why it ended or was refused, in words.
        var ending: String?
        /// The same in the kernel's English, for the tooltip.
        var endingHelp: String?
        /// How it ended or why it was refused, as the kernel gave it: the reason code, the end's
        /// kind and the kernel's own words (an end's `error`, a refusal's `reason`).
        var endCode: ReasonCode?
        var endReason: FlowEndReason?
        var endError: String?
        /// The observed side of a relay failure. A reset does not identify its root cause.
        var endPeer: String?
        var endIO: String?
        /// Settings the routing decision met that were left implicit or did not apply.
        var factKeys: [String] = []
        /// The destination's address family, when the kernel recorded it.
        var destinationFamily: InsightFamily?
        /// The rule that refused it, in words; nil to read it from `reason`.
        var rejectedRule: String?
        /// Why it failed in a word or two (`超时`, `被重置`, `拦截`); nil when it worked or ended
        /// for another reason, such as the app closing it.
        var failure: String?
        /// How long each stage of setting it up took, as far as the kernel saw.
        var timing: FlowTiming?
        var transfer: FlowTransfer?
        /// Who started it and where it goes, as the kernel groups them; nil from older kernels.
        var origin: FlowOrigin?
        var target: FlowTarget?
        /// What the kernel saw of it: the socket it reached, the process, the handshake, the
        /// session, who closed it, its rate curve and where its name came from.
        var detail: FlowDetail?
        /// Connections this row stands for when the same ones are merged (itself included),
        /// and their ids; one row stands for itself.
        var count = 1
        var members: [UInt64] = []
        /// The representative already carries its own identity. Keep the other
        /// active members' identities for actions captured before a refresh.
        var additionalMembers: [FlowRecord] = []
        /// Its tries, when it stands for several.
        var tries: [Try] = []

        init(_ f: Flow) {
            destination = f.destination
            domain = f.domain
            registrable = f.registrableDomain
            domainSource = f.domainSource
            sniff = f.sniff
            process = f.process
            recordedApp = f.app
            service = f.service
            networkId = f.networkId
            network = f.network
            inbound = f.inbound
            source = f.source
            outbound = f.route.outbound
            reason = f.rejection?.reason ?? f.route.reason
            selectors = f.route.selectors
            generation = f.generation
            state = f.state
            timing = f.timing
            transfer = f.transfer
            origin = f.origin
            target = f.target
            detail = f.detail
            factKeys = f.route.factKeys ?? []
            destinationFamily = f.destinationFamily
            if let end = f.end {
                ending = FlowRow.endLabel(end.reason, end.error, code: end.code, params: end.params)
                endingHelp = end.reasonHelp
                failure = FlowRow.failure(end.reason, end.error, code: end.code, params: end.params)
                endCode = end.code
                endReason = end.reason
                endPeer = end.params?["peer"]?.stringValue
                endIO = end.params?["io_kind"]?.stringValue
                endError = end.error
            }
            if let r = f.rejection {
                ending = FlowRow.rejectLabel(r.cause, r.method, code: r.code, params: r.params)
                endingHelp = r.reasonHelp
                endCode = r.code
                endError = r.reason
                rejectedRule = FlowRow.rejectedRule(r.code, r.params, reason: r.reason)
                failure = L("拦截")
            }
        }

        init(_ r: FlowRejection) {
            provisional = true
            destination = r.destination
            domain = r.domain
            registrable = r.registrableDomain
            domainSource = r.domainSource
            sniff = r.sniff
            process = r.process
            recordedApp = r.app
            service = r.service
            network = r.network
            inbound = r.inbound
            source = r.source
            origin = r.origin
            target = r.target
            outbound = ""
            reason = r.reason
            selectors = []
            state = .rejected
            ending = FlowRow.rejectLabel(r.cause, r.method, code: r.code, params: r.params)
            endingHelp = r.reasonHelp
            endCode = r.code
            endError = r.reason
            rejectedRule = FlowRow.rejectedRule(r.code, r.params, reason: r.reason)
            failure = L("拦截")
        }
    }

    public var destination: String { get { facts.value.destination } set { facts.value.destination = newValue } }
    public var domain: String? { get { facts.value.domain } set { facts.value.domain = newValue } }
    public var registrable: String? { get { facts.value.registrable } set { facts.value.registrable = newValue } }
    public var domainSource: DomainSource? { get { facts.value.domainSource } set { facts.value.domainSource = newValue } }
    public var sniff: ProtocolObservation? { get { facts.value.sniff } set { facts.value.sniff = newValue } }
    public var process: String? { get { facts.value.process } set { facts.value.process = newValue } }
    private var recordedApp: String? { get { facts.value.recordedApp } set { facts.value.recordedApp = newValue } }
    public var service: String? { get { facts.value.service } set { facts.value.service = newValue } }
    public var networkId: String? { get { facts.value.networkId } set { facts.value.networkId = newValue } }
    /// Whether a list of this network has it. One admitted while the kernel was still finding out
    /// which network this is has none, and is in every list.
    func isOn(_ network: String) -> Bool { networkId == nil || networkId == network }
    public var network: Network { get { facts.value.network } set { facts.value.network = newValue } }
    public var inbound: String { get { facts.value.inbound } set { facts.value.inbound = newValue } }
    public var source: String { get { facts.value.source } set { facts.value.source = newValue } }
    public var outbound: String { get { facts.value.outbound } set { facts.value.outbound = newValue } }
    public var reason: String { get { facts.value.reason } set { facts.value.reason = newValue } }
    public var selectors: [SelectorChoice] { get { facts.value.selectors } set { facts.value.selectors = newValue } }
    public var generation: UInt64 { get { facts.value.generation } set { facts.value.generation = newValue } }
    var session: Int { get { facts.value.session } set { facts.value.session = newValue } }
    var provisional: Bool { get { facts.value.provisional } set { facts.value.provisional = newValue } }
    public var state: FlowState { get { facts.value.state } set { facts.value.state = newValue } }
    public var ending: String? { get { facts.value.ending } set { facts.value.ending = newValue } }
    public var endingHelp: String? { get { facts.value.endingHelp } set { facts.value.endingHelp = newValue } }
    public var endCode: ReasonCode? { get { facts.value.endCode } set { facts.value.endCode = newValue } }
    public var endReason: FlowEndReason? { get { facts.value.endReason } set { facts.value.endReason = newValue } }
    /// A localized reason when supplied, or the original detail from an older kernel.
    public var disconnect: String? {
        guard !fellBack, let endError, !endError.isEmpty else { return nil }
        return endCode == nil ? endError : ending ?? endError
    }
    public var endError: String? { get { facts.value.endError } set { facts.value.endError = newValue } }
    package var endPeer: String? { get { facts.value.endPeer } set { facts.value.endPeer = newValue } }
    package var endIO: String? { get { facts.value.endIO } set { facts.value.endIO = newValue } }
    public var factKeys: [String] { get { facts.value.factKeys } set { facts.value.factKeys = newValue } }
    public var destinationFamily: InsightFamily? { get { facts.value.destinationFamily } set { facts.value.destinationFamily = newValue } }
    var rejectedRule: String? { get { facts.value.rejectedRule } set { facts.value.rejectedRule = newValue } }
    public var failure: String? { get { facts.value.failure } set { facts.value.failure = newValue } }
    public var timing: FlowTiming? { get { facts.value.timing } set { facts.value.timing = newValue } }
    public var transfer: FlowTransfer? { get { facts.value.transfer } set { facts.value.transfer = newValue } }
    public var origin: FlowOrigin? { get { facts.value.origin } set { facts.value.origin = newValue } }
    public var target: FlowTarget? { get { facts.value.target } set { facts.value.target = newValue } }
    public var detail: FlowDetail? { get { facts.value.detail } set { facts.value.detail = newValue } }
    public var count: Int { get { facts.value.count } set { facts.value.count = newValue } }
    public var members: [UInt64] { get { facts.value.members } set { facts.value.members = newValue } }
    var additionalMembers: [FlowRecord] { get { facts.value.additionalMembers } set { facts.value.additionalMembers = newValue } }
    package internal(set) var tries: [Try] { get { facts.value.tries } set { facts.value.tries = newValue } }

    /// Refused at once for the app to go on over TCP, as QUIC does not get through that way.
    /// The app loses nothing, so it is no refusal to the reader.
    public var fellBack: Bool { kind == .rejected && endCode == .routeQuicUnreachable }

    /// Whether it has a way out of its own. What was refused has none, except where the way
    /// was the reason.
    var hasExit: Bool { kind != .rejected || fellBack && !outbound.isEmpty }

    /// The name to show: the domain when known, else the destination's host.
    public var host: String { domain ?? HostPort.split(destination).host }

    /// The visible and copyable target. A learned name may have a different host
    /// from the original destination; only the latter supplies the port.
    public var targetAddress: String? {
        let (address, port) = HostPort.split(destination)
        let name = domain.flatMap { $0.isEmpty ? nil : $0 } ?? address
        guard !name.isEmpty else { return nil }
        guard let port, !port.isEmpty else { return name }
        return name.contains(":") ? "[\(name)]:\(port)" : "\(name):\(port)"
    }

    /// Historical IDs always take precedence over the recorded domain.
    public var siteDomain: String? { service == nil ? registrable : nil }

    /// The address behind a name that came from elsewhere, else nil.
    public var address: String? {
        let h = HostPort.split(destination).host
        return domain != nil && domain != h ? h : nil
    }
    public var port: String? { HostPort.split(destination).port }
    public var resultLabel: String {
        if let failure { return failure }
        if kind != .active { return L("已结束") }
        switch state {
        case .connecting: return L("建连中")
        case .dropped: return L("已丢弃")
        default: return L("活动中")
        }
    }

    public var rule: String {
        if kind == .rejected { return rejectedRule ?? reason }
        // Not chosen yet (`take`).
        return kind == .active && outbound.isEmpty ? "—" : ruleFromSummary(reason)
    }

    /// By the flow's state; `ended_ms` alone says nothing, since rejected flows carry it too.
    static func kind(_ f: Flow) -> Kind {
        switch f.state {
        case .rejected: .rejected
        case .closed: .ended
        case .connecting, .established, .dropped: .active
        case .unknown: f.rejection != nil ? .rejected : f.end != nil ? .ended : .active
        }
    }

    public init(flow f: Flow) {
        id = f.id
        kind = Self.kind(f)
        downRate = f.downloadRate
        upRate = f.uploadRate
        downloaded = f.downloadedBytes
        uploaded = f.uploadedBytes
        startedMs = f.startedMs
        endedMs = f.endedMs
        facts = Shared(Facts(f))
    }

    public init(rejection r: FlowRejection, at ms: UInt64) {
        id = r.id
        kind = .rejected
        startedMs = ms
        endedMs = ms
        facts = Shared(Facts(r))
    }

    /// The row an active flow becomes when it ends.
    public func ended(_ end: FlowEnd, at ms: UInt64) -> FlowRow {
        var r = self
        r.kind = .ended
        r.endedMs = ms
        r.downRate = 0
        r.upRate = 0
        r.downloaded = end.downloadedBytes
        r.uploaded = end.uploadedBytes
        r.sniff = end.sniff
        r.process = end.process ?? process
        r.domain = end.domain ?? domain
        r.registrable = end.registrableDomain ?? registrable
        r.state = .closed
        r.service = end.service ?? service
        r.ending = Self.endLabel(end.reason, end.error, code: end.code, params: end.params)
        r.endingHelp = end.reasonHelp
        r.failure = Self.failure(end.reason, end.error, code: end.code, params: end.params)
        r.endCode = end.code
        r.endReason = end.reason
        r.endPeer = end.params?["peer"]?.stringValue
        r.endIO = end.params?["io_kind"]?.stringValue
        r.endError = end.error
        r.recordedApp = end.app ?? recordedApp
        r.timing = end.timing ?? timing
        r.transfer = end.transfer ?? transfer
        r.origin = end.origin ?? origin
        r.target = end.target ?? target
        r.detail = end.detail ?? detail
        if !end.route.outbound.isEmpty { r.take(end.route) }
        return r
    }

    /// The way a connection goes, which a datagram session has only once it sent something.
    mutating func take(_ route: RouteSummary) {
        outbound = route.outbound
        reason = route.reason
        selectors = route.selectors
        factKeys = route.factKeys ?? []
    }

    public mutating func apply(_ t: FlowTraffic) {
        // Most seconds say again what is known: writing it would part the row from its copies.
        if network == .udp, sniff != t.sniff { sniff = t.sniff }
        if let name = t.process, name != process { process = name }
        if let a = t.app, a != recordedApp { recordedApp = a }
        if let o = t.origin, o != origin { origin = o }
        if let x = t.target, x != target { target = x }
        downRate = t.downloadRate
        upRate = t.uploadRate
        downloaded = t.downloadedBytes
        uploaded = t.uploadedBytes
        // The stages arrive once, with the second of the first download.
        if let stages = t.timing { timing = stages }
        // A name read from the first data arrives once; the row keeps its place.
        if let d = t.domain {
            service = t.service
            domain = d
            registrable = t.registrableDomain
            domainSource = t.domainSource ?? .sniff
        }
    }

    /// The app that opened it: a bundle's name (`Safari` for `/Applications/Safari.app/…`),
    /// else the process's file name; nil when the kernel does not know.
    public var app: String? {
        if let recordedApp, !recordedApp.isEmpty { return recordedApp }
        guard let process, !process.isEmpty else { return nil }
        if let r = process.range(of: ".app/") {
            return process[..<r.lowerBound].split(separator: "/").last.map(String.init)
        }
        return process.split(separator: "/").last.map(String.init)
    }

    /// The transport and observed protocol below the target, e.g. `TCP · TLS`.
    public var kindLine: String {
        var parts = [network.rawValue.uppercased()]
        if let p = sniff?.protocol { parts.append(p.uppercased()) }
        return parts.joined(separator: " · ")
    }

    /// Where it went: `代理 → company-naive` through a group, the node alone, `直连`, or
    /// `拦截`.
    public var routeLabel: String {
        if kind == .rejected { return L("拦截") }
        if let s = selectors.first { return "\(s.group) → \(Labels.outbound(outbound))" }
        return Labels.outbound(outbound)
    }

    /// `203.0.113.10 · 端口 443 · TCP · proxy → tokyo-naive`: the line under the target.
    public var subtitle: String {
        var parts: [String] = []
        if let a = address { parts.append(a) }
        if let p = port { parts.append(L("端口 %@", p)) }
        parts.append(network.rawValue.uppercased())
        if let p = sniff?.protocol { parts.append(p.uppercased()) }
        if let process { parts.append(process) }
        if !selectors.isEmpty {
            parts.append(selectors.map { "\($0.group) → \(Labels.outbound($0.member))" }.joined(separator: L("，")))
        }
        return parts.joined(separator: " · ")
    }

    public func matches(_ query: String) -> Bool {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        if q.isEmpty { return true }
        let target = HostPort.split(q)
        if ServiceLabel.isDomain(target.host) {
            guard target.port == nil || target.port == port else { return false }
            return host.lowercased() == target.host || registrable?.lowercased() == target.host
                || (registrable == nil && host.lowercased().hasSuffix("." + target.host))
                || HostPort.split(destination).host.lowercased() == target.host
        }
        if q.contains(":"), targetAddress?.lowercased().contains(q) == true { return true }
        return [destination, domain ?? "", service ?? "", outbound, rule, inbound, source, network.rawValue, sniff?.protocol ?? "", process ?? ""]
            .contains { $0.lowercased().contains(q) }
            || selectors.contains { $0.group.lowercased().contains(q) || $0.member.lowercased().contains(q) }
    }

    /// Why a flow ended: the reason code's words, or the end's kind (and the kernel's error)
    /// from a kernel without codes.
    public static func endLabel(
        _ reason: FlowEndReason, _ error: String?, code: ReasonCode? = nil, params: [String: JSONValue]? = nil
    ) -> String {
        if let code, let phrase = ReasonText.phrase(code, params ?? [:]) { return phrase }
        let base =
            switch reason {
            case .completed: TextTable.text(.reason, "flow.completed")
            case .error: L("出错")
            case .idleTimeout: TextTable.text(.reason, "flow.idle_timeout")
            case .closed: TextTable.text(.reason, "flow.closed")
            case .reload: TextTable.text(.reason, "flow.reload")
            case .selectorChanged: TextTable.text(.reason, "flow.selector_changed")
            case .shutdown: TextTable.text(.reason, "flow.shutdown")
            case .unknown(let v): v
            }
        return error.map { L("%@：%@", base, $0) } ?? base
    }

    /// A failed flow's failure in a word or two, for the table; nil when it did not fail.
    /// Only the far side's failures count: an app resetting its own connection is the
    /// app's business.
    public static func failure(
        _ reason: FlowEndReason, _ error: String?, code: ReasonCode? = nil, params: [String: JSONValue]? = nil
    ) -> String? {
        let p = params ?? [:]
        switch code {
        case .outboundTimeout?: return TextTable.text(.word, "io_kind.timed out")
        case .tailscalePeerOffline?: return L("对方离线")
        case .outboundConnectRefused?: return L("被拒")
        case .outboundDnsFailed?: return TextTable.text(.reason, "latency.resolve")
        case .outboundCertificate?: return TextTable.text(.reason, "outbound.certificate")
        case .outboundAuth?: return TextTable.text(.reason, "outbound.auth")
        case .outboundProtocol?: return TextTable.text(.reason, "outbound.protocol")
        case .outboundRejected?, .outboundDropped?: return L("被拒")
        case .outboundUnsupported?: return TextTable.text(.reason, "import.unsupported")
        case .outboundIo?, .outboundFailed?, .flowFailed?: return Self.ioFailure(p["io_kind"]?.stringValue) ?? L("失败")
        case .flowRelayFailed?:
            if p["peer"]?.stringValue == "app" { return nil }
            return Self.ioFailure(p["io_kind"]?.stringValue) ?? L("中断")
        case nil, .unknown?:
            guard reason == .error else { return nil }
            let e = (error ?? "").lowercased()
            if e.hasPrefix("app ") { return nil }
            return Self.ioFailure(e) ?? L("失败")
        default:
            return nil
        }
    }

    /// An I/O error's kind (`io::ErrorKind` as it prints, or an error naming it) in a word.
    static func ioFailure(_ kind: String?) -> String? {
        guard let k = kind?.lowercased() else { return nil }
        if k.contains("timed out") || k.contains("timeout") { return TextTable.text(.word, "io_kind.timed out") }
        if k.contains("reset") { return L("被重置") }
        if k.contains("refused") { return L("被拒") }
        if k.contains("unreachable") { return TextTable.text(.word, "io_kind.host unreachable") }
        if k.contains("broken pipe") || k.contains("aborted") || k.contains("end of file") { return L("中断") }
        return nil
    }

    /// Why a flow was refused, and `（丢弃）` when silently. A rule's refusal says no more
    /// than that: the rule is in a column of its own.
    public static func rejectLabel(
        _ cause: RejectCause, _ method: RejectMethod, code: ReasonCode? = nil, params: [String: JSONValue]? = nil
    ) -> String {
        let phrase = code.flatMap { $0 == .routeRuleRejected ? TextTable.text(.reason, "route.rule_rejected") : ReasonText.phrase($0, params ?? [:]) }
        let byCause =
            switch cause {
            case .rule: TextTable.text(.reason, "route.rule_rejected")
            case .flowLimit: TextTable.text(.reason, "route.flow_limit")
            case .block: TextTable.text(.reason, "latency.blocked")
            case .unsupported: L("出站带不了")
            case .observation: L("路径不通")
            case .unknown(let v): v
            }
        let why = phrase ?? byCause
        return method == .drop ? L("%@（丢弃）", why) : why
    }

    /// The rule that refused a flow, named as the rule column names others: its name, its
    /// number, `默认`; `—` for a refusal no rule made. Nil without a code, to show the
    /// kernel's reason as it is.
    static func rejectedRule(_ code: ReasonCode?, _ params: [String: JSONValue]?, reason: String) -> String? {
        switch code {
        case .routeRuleRejected?:
            let p = params ?? [:]
            if let name = p["rule_name"]?.stringValue { return name }
            return p["rule"]?.intValue.map { L("规则 %@", $0 + 1) } ?? L("默认")
        case .routeFlowLimit?, .routeNoRoute?, .routeQuicUnreachable?: return "—"
        case nil, .unknown?: return nil
        default: return ruleFromSummary(reason)
        }
    }

    public static func domainSourceLabel(_ s: DomainSource) -> String {
        switch s {
        case .request: L("入站给的")
        case .fakeip: "FakeIP"
        case .reverse: L("DNS 反查")
        case .sniff: L("嗅探")
        case .unknown(let v): v
        }
    }
}

/// A temporary rule sending a host somewhere else, as the panel adds it: one rule in front
/// of the others, so later edits to the rest of the file still show through.
public enum Reroute {
    /// `base`, or `base 2`, `base 3`… when a route rule already has that name.
    public static func uniqueName(_ base: String, rules: [JSONValue]) -> String {
        let names = Set(rules.compactMap { $0["name"]?.stringValue })
        if !names.contains(base) { return base }
        var n = 2
        while names.contains("\(base) \(n)") { n += 1 }
        return "\(base) \(n)"
    }

    /// What the rule matches.
    public enum Scope: String, CaseIterable, Sendable {
        /// The host name exactly (`domain`), or the single address.
        case exact
        /// The registrable domain, or the domains of the site, and everything under it
        /// (`domain_suffix`).
        case registrable
        /// Everything the app that opened it opens.
        case app
    }

    /// The app that opened a connection: its shown name, and what a rule knows it by.
    public struct App: Equatable, Sendable {
        public let name: String
        /// `package_name` for an app, whose helpers and system services the kernel counts as
        /// it; `process_name` for a program that is no app.
        let field: String
        let value: String

        /// Nil unless the kernel took the connection for an app's and saw its executable: a
        /// process of the system stands for nobody, and a phone tells none.
        public init?(_ row: FlowRow) {
            guard let origin = row.origin, origin.kind == .app,
                  let process = row.detail?.processPath?.split(separator: "/").last else { return nil }
            name = InsightConnections.name(origin)
            field = origin.key == process ? "process_name" : "package_name"
            value = origin.key
        }
    }

    /// A site as a whole: the domains of it that connections went to. The rule is called by its
    /// key, which stays; what the site calls itself comes and goes.
    public struct Site: Equatable, Sendable {
        public let name: String
        let domains: [String]

        package init(_ site: SiteKey, domains: [String]) {
            name = site.key
            self.domains = domains.isEmpty ? [site.key] : domains
        }
    }

    /// Where the rule goes.
    public enum Position: Equatable, Sendable {
        /// In front of the rule that currently routes the connection, so only this
        /// connection's own rule is overtaken.
        case before(Int)
        /// At the end: the connection fell through to `route.final`.
        case end
    }

    /// What the rules `patch` makes for a while are called by, before what they are for.
    static let prefix = L("临时：")

    /// The rule that a temporary change puts in and nothing else, by name, and what it is for.
    package static func rule(of overlay: Overlay) -> (name: String, target: String)? {
        guard let ops = overlay.ops.arrayValue, ops.count == 1, ops[0]["op"]?.stringValue == "insert_rule",
              let name = ops[0]["value"]?["name"]?.stringValue else { return nil }
        return (name, name.hasPrefix(prefix) ? String(name.dropFirst(prefix.count)) : name)
    }

    public static func isIP(_ host: String) -> Bool {
        host.contains(":") || host.range(of: #"^[\d.]+$"#, options: .regularExpression) != nil
    }

    static func single(_ address: String) -> String {
        address.contains("/") ? address : address + (address.contains(":") ? "/128" : "/32")
    }

    /// What a rule for `host` at `scope` matches, as shown to the user. `registrable` is the
    /// host's registrable domain as the kernel gives it; without one the rule stays exact.
    public static func target(_ host: String, registrable: String? = nil, scope: Scope, app: App? = nil, site: Site? = nil) -> String {
        if scope == .app, let app { return app.name }
        if scope == .registrable, let site { return site.name }
        guard !isIP(host), scope == .registrable, let registrable else { return host }
        return "*.\(registrable)"
    }

    /// The rule that sends it to `outbound`. `ends`: by itself, after a while.
    static func rule(
        host: String, registrable: String? = nil, scope: Scope = .exact, outbound: String, rules: [JSONValue],
        app: App? = nil, site: Site? = nil, ends: Bool = true
    ) -> JSONValue {
        let name = uniqueName((ends ? prefix : "") + target(host, registrable: registrable, scope: scope, app: app, site: site), rules: rules)
        var rule: [String: JSONValue] = ["name": .string(name), "to": .string(outbound)]
        if scope == .app, let app {
            rule[app.field] = .array([.string(app.value)])
        } else if scope == .registrable, let site {
            var draft = RuleDraft()
            draft.name = name
            draft.outbound = outbound
            draft.rows = RuleDraft.siteRows(site.domains)
            draft.either = true
            return draft.rule
        } else if isIP(host) {
            rule["ip_cidr"] = .array([.string(single(host))])
        } else if scope == .registrable, let registrable {
            rule["domain_suffix"] = .array([.string(registrable)])
        } else {
            rule["domain"] = .array([.string(host)])
        }
        return .object(rule)
    }

    /// The change that puts it in for a while.
    static func patch(_ rule: JSONValue, position: Position) -> String {
        var op: [String: JSONValue] = ["op": .string("insert_rule"), "section": .string("rules"), "value": rule]
        if case .before(let i) = position { op["before"] = .number(Double(i)) }
        return RuleChange.json([.object(op)])
    }

    public static func patch(
        host: String, registrable: String? = nil, scope: Scope = .exact, outbound: String, rules: [JSONValue],
        position: Position, app: App? = nil, site: Site? = nil, ends: Bool = true
    ) -> String {
        patch(rule(host: host, registrable: registrable, scope: scope, outbound: outbound, rules: rules, app: app, site: site, ends: ends), position: position)
    }
}

/// Log lines kept on screen, newest last, bounded.
public enum LogBuffer {
    public static let order: [LogLevel] = [.error, .warn, .info, .debug, .trace]

    /// Whether `level` is at least as severe as `threshold`.
    public static func shown(_ level: LogLevel, at threshold: LogLevel) -> Bool {
        (order.firstIndex(of: level) ?? order.count) <= (order.firstIndex(of: threshold) ?? order.count)
    }

    /// Adds newer entries at the end, keeping `limit` and dropping duplicates by `seq`.
    public static func append(_ entries: [LogEntry], _ new: [LogEntry], limit: Int) -> [LogEntry] {
        let last = entries.last?.seq ?? 0
        var out = entries + new.filter { $0.seq > last }
        if out.count > limit { out.removeFirst(out.count - limit) }
        return out
    }

    /// Adds older entries in front (paging back), up to `limit`.
    public static func prepend(_ entries: [LogEntry], _ older: [LogEntry], limit: Int) -> [LogEntry] {
        let first = entries.first?.seq ?? .max
        let out = older.filter { $0.seq < first }.sorted { $0.seq < $1.seq } + entries
        return out.count > limit ? Array(out.prefix(limit)) : out
    }

    public static func label(_ l: LogLevel) -> String {
        switch l {
        case .error: L("错误")
        case .warn: L("警告")
        case .info: L("信息")
        case .debug: L("调试")
        case .trace: L("跟踪")
        case .unknown(let v): v
        }
    }
}

extension TailscalePeer {
    /// `中继 · tok`, `直连`, `空闲`.
    public var pathLabel: String {
        switch path {
        case .direct: TextTable.text(.word, "mode.direct")
        case .relay: (relayName ?? relay).map { L("中继 · %@", $0) } ?? L("中继")
        case .idle: L("空闲")
        case .unknown: L("路径未知")
        }
    }

    public func matches(_ query: String) -> Bool {
        matchesNormalized(query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
    }

    func matchesNormalized(_ q: String) -> Bool {
        if q.isEmpty { return true }
        let identity = [hostname, name, os, relay ?? "", relayName ?? "", directAddress ?? ""]
        return [identity, addresses, subnets, tags].contains { $0.contains { $0.lowercased().contains(q) } }
    }

    /// Online peers first, then by name, as the list shows them.
    public static func listOrder(_ a: TailscalePeer, _ b: TailscalePeer) -> Bool {
        let ao = a.online == true
        let bo = b.online == true
        return ao != bo ? ao : a.name.localizedStandardCompare(b.name) == .orderedAscending
    }
}

/// The MagicDNS name without the tailnet suffix, which the page shows once.
public func shortTailnetName(_ name: String, suffix: String?) -> String {
    guard let suffix, name.hasSuffix(".\(suffix)") else { return name }
    return String(name.dropLast(suffix.count + 1))
}

/// Connections to the same place merged into one row, so a target reached many times
/// (time servers, a chatty API) takes one line: same state, target, port, network, rule,
/// way out and app. The newest one leads; counts, rates and bytes add up.
public enum FlowMerge {
    public static func merge(_ rows: [FlowRow]) -> [FlowRow] {
        struct Key: Hashable {
            let kind: FlowRow.Kind, host: String, port: String?, network: Network, rule: String, outbound: String, process: String?
            let service: String?
            let networkId: String?
            let generation: UInt64
            /// A failure stays its own row, so the ones that worked do not hide it.
            let failure: String?
        }
        var order: [Key] = []
        var merged: [Key: FlowRow] = [:]
        for r in rows {
            let k = Key(
                kind: r.kind, host: r.host, port: r.port, network: r.network, rule: r.rule, outbound: r.outbound, process: r.process,
                service: r.service, networkId: r.networkId, generation: r.generation, failure: r.failure)
            if var m = merged[k] {
                m.count += 1
                m.members.append(r.id)
                if r.kind == .active { m.additionalMembers.append(.init(r)) }
                m.downRate += r.downRate
                m.upRate += r.upRate
                m.downloaded += r.downloaded
                m.uploaded += r.uploaded
                merged[k] = m
            } else {
                var m = r
                m.members = [r.id]
                merged[k] = m
                order.append(k)
            }
        }
        return order.compactMap { merged[$0] }
    }
}

/// Which connections the table shows by their way out.
public enum RouteFilter: String, CaseIterable, Sendable {
    case all, proxy, direct, endpoint, rejected, unknown

    public var label: String {
        switch self {
        case .all: L("全部")
        case .proxy: L("代理")
        case .direct: TextTable.text(.word, "mode.direct")
        case .endpoint: L("组网")
        case .rejected: L("拦截")
        case .unknown: L("未识别")
        }
    }

    /// Match the actual outbound, never the current selection of its group.
    public func admits(_ r: FlowRow, role: Catalog.Role?) -> Bool {
        if self == .all { return true }
        if r.kind == .rejected || r.state == .dropped || role == .block { return self == .rejected }
        if r.outbound.isEmpty { return self == .unknown }
        switch role {
        case .direct: return self == .direct
        case .node: return self == .proxy
        case .endpoint: return self == .endpoint
        default: return self == .unknown
        }
    }
}

