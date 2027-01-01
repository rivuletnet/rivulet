import Foundation
import RivuletControl

/// Turns a `route.explain` record (an open JSON object in the schema) into rows a person can
/// read: each rule consulted, whether it matched and why, and where the flow goes. The same
/// reading as the panel (`panel/src/lib/explain.ts`).
public struct Explanation: Equatable, Sendable {
    public enum RowResult: Equatable, Sendable { case matched, missed, skipped, pending }

    public struct Row: Equatable, Sendable, Identifiable {
        /// Zero-based user rule index, absent for inference or final.
        public var index: Int?
        public var name: String
        public var result: RowResult
        public var why: String
        public var id: String { index.map(String.init) ?? "final" }
    }

    public enum Verdict: Equatable, Sendable {
        case route(outbound: String, chain: [String])
        case reject(drop: Bool)
        case pending(need: String)
        case error(String)
    }

    public var destination = ""
    public var rows: [Row] = []
    public var verdict: Verdict?
    public var matched: Row?
    /// An inferred decision has no rule index either, but must not highlight the default.
    public private(set) var usedDefault = false
    public var resolution: String?
    public var process: String?

    public init(record: JSONValue, rules: [JSONValue]) {
        destination = record["destination"]?.stringValue ?? ""
        let mode = record["mode"]?.stringValue
        let trace = record["trace"]
        for e in trace?["events"]?.arrayValue ?? [] {
            if e["event"]?.stringValue == "process", let ms = e["elapsed_ms"]?.intValue {
                let identity = e["identity"]
                let owner = identity?["package"]?.stringValue ?? identity?["path"]?.stringValue ?? identity?["name"]?.stringValue
                let reason = e["reason"]?.stringValue ?? L("未知原因")
                process = L("应用查询 · %@ · %@ 毫秒", owner ?? L("未识别（%@）", reason), ms)
            }
            guard let index = e["rule"]?.intValue else { continue }
            let raw = rules.indices.contains(index) ? rules[index] : nil
            switch e["event"]?.stringValue {
            case "rule":
                let result: RowResult =
                    switch e["result"]?.stringValue {
                    case "matched": .matched
                    case "skipped": .skipped
                    default: .missed
                    }
                let row = Row(
                    index: index, name: Self.ruleName(index, e["name"]?.stringValue, raw), result: result,
                    why: result == .matched
                        ? Self.matchedWhy(raw, destination: destination, mode: mode, network: trace?["current_network"])
                        : Self.missedWhy(e["reason"]?.stringValue, raw))
                // A resolved trace records both the request and the rule it resumed.
                if rows.last?.result == .pending, rows.last?.index == index { rows.removeLast() }
                rows.append(row)
                if result == .matched { matched = row }
            case "requested":
                rows.append(
                    Row(
                        index: index, name: Self.ruleName(index, nil, raw), result: .pending,
                        why: e["need"]?.stringValue == "resolve" ? L("要解析域名才能判断，解释到这里为止") : L("要识别连接里的域名才能判断")))
            default:
                break
            }
        }
        let decision = trace?["decision"]
        if let decision, decision["rule"] == .null, matched == nil {
            let row: Row
            if let key = decision["inferred"]?.stringValue {
                row = Row(index: nil, name: L("推导规则"), result: .matched, why: L("使用目标的默认去向 %@", key))
            } else {
                usedDefault = true
                row = Row(index: nil, name: L("默认"), result: .matched, why: L("没有规则命中，走默认出口"))
            }
            rows.append(row)
            matched = row
        }
        let route = record["route"]
        if let outbound = route?["outbound"]?.stringValue {
            verdict = .route(outbound: outbound, chain: (route?["chain"]?.arrayValue ?? []).compactMap(\.stringValue))
        } else if let error = route?["error"]?.stringValue {
            verdict = .error(error)
        } else if let reject = decision?["action"]?["reject"] {
            verdict = .reject(drop: reject.stringValue == "drop")
        } else if let need = record["pending"]?.stringValue {
            verdict = .pending(need: need)
        }
        if let r = record["resolution"] { resolution = Self.describeResolution(r) }
    }

    /// Where the rule sends it, before any group chooses: a group, or an outbound itself.
    var target: String? {
        guard case .route(let outbound, let chain)? = verdict else { return nil }
        return chain.first ?? outbound
    }

    /// The rule a new one has to stand before to have what was asked about: the one that matched,
    /// or the one that waits for an address or a name and may.
    var taker: Int? {
        if let matched { return matched.index }
        return rows.last.flatMap { $0.result == .pending ? $0.index : nil }
    }

    /// Why it goes as it does, or, when no rule is known to match, what the last one looked at was.
    package var reason: String? {
        matched?.why ?? rows.last.map { $0.result == .pending ? L("%@：%@", $0.name, $0.why) : $0.why }
    }

    /// Where a new rule for the connection goes: before the rule that takes it, at the end when
    /// `route.final` decided, at the top when nothing is known.
    var position: Reroute.Position {
        taker.map { .before($0) } ?? (matched == nil ? .before(0) : .end)
    }

    /// A connection no longer open is explained as if it were made now, with the
    /// configuration of now: where that would send it, when it is not where its record says
    /// it went (`现在会走 tokyo-naive`, `现在会被拦截`); nil when they agree, when the
    /// explanation has no verdict, or for one still open, whose explanation is its own.
    public func nowGoes(_ row: FlowRow) -> String? {
        guard row.kind != .active else { return nil }
        switch verdict {
        case .route(let outbound, _)?:
            return row.kind == .ended && outbound == row.outbound ? nil : L("现在会走 %@", outbound)
        case .reject?:
            return row.kind == .rejected ? nil : L("现在会被拦截")
        case nil, .pending?, .error?:
            return nil
        }
    }

    public static func ruleName(_ index: Int, _ name: String?, _ raw: JSONValue?) -> String {
        if let name, !name.isEmpty { return name }
        if let n = raw?["name"]?.stringValue, !n.isEmpty { return n }
        return L("规则 %@", index + 1)
    }

    static func strings(_ v: JSONValue?) -> [String] {
        switch v {
        case .array(let a)?: a.map { $0.stringValue ?? $0.description }
        case .string(let s)?: [s]
        case nil, .null?: []
        case let other?: [other.description]
        }
    }

    static func networkTypes(_ rule: JSONValue) -> [String] {
        strings(rule["network_type"]).map(NetworkNames.type)
    }

    static func short(_ list: [String], max: Int = 2) -> String {
        list.count <= max ? list.joined(separator: L("、")) : list.prefix(max).joined(separator: L("、")) + L(" 等 %@ 个", list.count)
    }

    /// Why a rule that matched did so, from its conditions and the destination.
    static func matchedWhy(_ rule: JSONValue?, destination: String, mode: String?, network: JSONValue? = nil) -> String {
        guard let rule else { return L("没有规则命中，走默认出口") }
        let (host, port) = HostPort.split(destination)
        func suffixMatches(_ suffix: String) -> Bool {
            let s = suffix.hasPrefix(".") ? String(suffix.dropFirst()) : suffix
            return host == s || host.hasSuffix("." + s)
        }
        if let s = strings(rule["domain_suffix"]).first(where: suffixMatches) {
            return L("域名后缀 %@ 命中", s.hasPrefix(".") ? String(s.dropFirst()) : s)
        }
        if strings(rule["domain"]).contains(host) { return L("域名 %@ 命中", host) }
        if let k = strings(rule["domain_keyword"]).first(where: { host.contains($0) }) { return L("域名包含 %@", k) }
        if rule["rule_set"] != nil { return L("在规则集 %@ 里", short(strings(rule["rule_set"]))) }
        if rule["ip_is_private"] == .bool(true) { return L("目标是私有地址") }
        if rule["ip_cidr"] != nil { return L("目标在 %@ 里", short(strings(rule["ip_cidr"]))) }
        if rule["mode"] != nil { return L("当前模式是%@", Labels.mode(mode ?? strings(rule["mode"]).first ?? "")) }
        if rule["network"] != nil { return L("网络是 %@", short(strings(rule["network"]).map { $0.uppercased() })) }
        if rule["ip_protocol"] != nil { return L("IP 协议是 %@", short(strings(rule["ip_protocol"]).map { $0.uppercased() })) }
        if rule["wifi_ssid"] != nil { return L("当前 Wi-Fi 是 %@", network?["wifi_ssid"]?.stringValue ?? short(strings(rule["wifi_ssid"]))) }
        if rule["network_type"] != nil { return L("当前网络是 %@", network?["network_type"]?.stringValue.map(NetworkNames.type) ?? short(networkTypes(rule))) }
        if rule["inbound"] != nil { return L("来自入站 %@", short(strings(rule["inbound"]))) }
        if rule["port"] != nil, port != nil { return L("端口 %@", port!) }
        return L("条件全部满足")
    }

    /// Why a rule did not match, from the failed condition the kernel reports.
    static func missedWhy(_ reason: String?, _ rule: JSONValue?) -> String {
        let r = rule ?? .object([:])
        // The network's own facts are missing, whichever condition asked.
        if reason == "wifi_name_unavailable" { return L("读不到当前 Wi-Fi 名") }
        if reason == "network_unknown" { return L("当前网络未知") }
        if reason == "LAN target not specified" { return L("没有写明这个局域网目标") }
        if reason == "Tailscale target not specified" { return L("没有写明这个 Tailscale 目标") }
        // A condition the rule does not have itself failed inside one of its rule sets.
        let own = reason == nil || r[reason!] != nil || reason == "resolve_disabled" || reason == "disabled"
        if !own, r["rule_set"] != nil, !["any", "all", "not", "candidates_disagree"].contains(reason!) {
            return L("不在规则集 %@ 里", short(strings(r["rule_set"])))
        }
        switch reason {
        case "mode": return L("当前模式不是%@", short(strings(r["mode"]).map(Labels.mode)))
        case "network": return L("网络不是 %@", short(strings(r["network"]).map { $0.uppercased() }))
        case "ip_protocol": return L("IP 协议不是 %@", short(strings(r["ip_protocol"]).map { $0.uppercased() }))
        case "wifi_ssid": return L("当前 Wi-Fi 不是 %@", short(strings(r["wifi_ssid"])))
        case "network_type": return L("当前网络不是 %@", short(networkTypes(r)))
        case "inbound": return L("不是从入站 %@ 进来的", short(strings(r["inbound"])))
        case "port", "port_range": return L("端口不符")
        case "source_port", "source_port_range": return L("来源端口不符")
        case "domain": return L("域名不是 %@", short(strings(r["domain"])))
        case "domain_suffix": return L("域名后缀不是 %@", short(strings(r["domain_suffix"])))
        case "domain_keyword": return L("域名不包含 %@", short(strings(r["domain_keyword"])))
        case "domain_wildcard", "domain_regex": return L("域名不符合规则里的模式")
        case "rule_set": return L("不在规则集 %@ 里", short(strings(r["rule_set"])))
        case "ip_is_private": return L("目标不是私有地址")
        case "ip_cidr":
            // `ip_is_private` is checked as an address range too.
            if r["ip_cidr"] == nil, r["ip_is_private"] != nil { return L("目标不是私有地址") }
            let list = strings(r["ip_cidr"])
            return list.isEmpty ? L("目标地址不符") : L("目标不在 %@ 里", short(list))
        case "source_ip_cidr", "source_ip_is_private": return L("来源地址不符")
        case "resolve_disabled": return L("目标是域名且规则不解析，IP 条件不成立")
        case "auth_user": return L("认证用户不符")
        case "any", "all", "not": return L("组合条件不成立")
        case "candidates_disagree": return L("同一地址对应的几个域名结论不一致")
        case "disabled": return L("已停用")
        case nil: return L("条件不成立")
        case let other?: return L("条件 %@ 不成立", other)
        }
    }

    /// `api.example.com 解析为 203.0.113.7（remote-dns，24 ms）`; nil when no lookup was made
    /// (`resolution` is null) or its result is missing.
    static func describeResolution(_ r: JSONValue) -> String? {
        guard case .object = r, let result = r["result"], result != .null else { return nil }
        var how = strings(r["servers"]).joined(separator: L("、"))
        if case .number(let ms)? = r["elapsed_ms"] { how += how.isEmpty ? "\(Int(ms)) \(Format.msUnit)" : L("，%@ %@", Int(ms), Format.msUnit) }
        let what: String
        if let addrs = result["addresses"]?.arrayValue, !addrs.isEmpty {
            what = L("解析为 ") + addrs.compactMap(\.stringValue).joined(separator: L("、"))
        } else if let failed = result["failed"] {
            what = L("解析失败（%@）", failed.stringValue ?? failed.description)
        } else {
            what = L("解析后没有地址")
        }
        return "\(r["name"]?.stringValue ?? "") \(what)\(how.isEmpty ? "" : L("（%@）", how))"
    }
}

/// Splits `host:port`, `[v6]:port` and bare hosts.
public enum HostPort {
    public static func split(_ s: String) -> (host: String, port: String?) {
        if s.hasPrefix("["), let close = s.firstIndex(of: "]") {
            let host = String(s[s.index(after: s.startIndex)..<close])
            let rest = s[s.index(after: close)...]
            return (host, rest.hasPrefix(":") ? String(rest.dropFirst()) : nil)
        }
        let colons = s.filter { $0 == ":" }.count
        if colons == 1, let i = s.lastIndex(of: ":") {
            return (String(s[..<i]), String(s[s.index(after: i)...]))
        }
        return (s, nil)
    }
}

/// `rule 4 (AI 服务), 节点选择 selects 东京 01` → `AI 服务`; `rule 4` → `规则 4` (the kernel
/// numbers rules from 1 here); `final` → `默认`. The number of the rule a reason
/// names when the rule has no name: `rule 4` is 4, `rule 2 (ads)` and `final` are
/// nil.
public func unnamedRule(_ reason: String) -> Int? {
    guard let r = reason.range(of: #"^rule (\d+)(?![\d ]*\()"#, options: .regularExpression) else { return nil }
    return Int(reason[r].dropFirst(5))
}

public func ruleFromSummary(_ reason: String) -> String {
    if reason.hasPrefix("inferred route.lan_direct ") { return L("局域网直连") }
    if reason.hasPrefix("final") { return L("默认") }
    if reason.hasPrefix("rule "), let r = reason.range(of: #"^rule (\d+)(?: \(([^)]*)\))?"#, options: .regularExpression) {
        let head = String(reason[r])
        if let open = head.firstIndex(of: "("), let close = head.lastIndex(of: ")") {
            return String(head[head.index(after: open)..<close])
        }
        let digits = head.dropFirst(5)
        if let n = Int(digits) { return L("规则 %@", n) }
    }
    return reason
}

extension Explain {
    /// A live flow is explained by id (its sniffed name and inbound included); others by
    /// destination, as a hypothetical connection.
    init(_ row: FlowRow) {
        if row.kind == .active {
            self.init(variant: .flowId(row.id))
        } else {
            self.init(
                variant: .destination(row.domain.map { "\($0):\(row.port ?? "443")" } ?? row.destination),
                inbound: row.inbound, network: row.network)
        }
    }
}
