import Foundation
import RivuletControl

/// Where the sample's rules in effect send a destination, and what a change of them would send
/// elsewhere, as a kernel works it out.
extension SampleKernel {
    /// The answer to `params` by the rules in effect instead of the one kept, `value`; what a
    /// test had it answer and other questions stay as they are.
    func routed<P>(_ params: P, _ value: (any Sendable)?) -> (any Sendable)? {
        guard let view = response(Methods.configGet.name, as: ConfigView.self),
              let state = response(Methods.stateGet.name, as: RuntimeState.self) else { return value }
        switch (params, value) {
        case (let p as Explain, is JSONValue):
            guard case .destination(let target) = p.variant else { return value }
            return Self.explain(target, resolve: p.resolve == true, view.config, state)
        case (let p as PlanRequest, var preview as RoutePreview):
            guard case .patch(let patch) = p.variant, let ops = Self.ruleOps(patch),
                  let rules = Self.apply(ops, to: Profile.rules(view.config)) else { return value }
            preview.changed = changes(from: view.config, to: Self.with(rules, view.config), state)
            return preview
        default: return value
        }
    }

    private static func explain(_ target: String, resolve: Bool, _ config: JSONValue, _ state: RuntimeState) -> JSONValue {
        let (host, port) = HostPort.split(target)
        let rules = Profile.rules(config)
        let asks = resolve ? nil : rules.firstIndex { holds($0, host, port, .tcp, state.mode) != false }
            .flatMap { holds(rules[$0], host, port, .tcp, state.mode) == nil ? $0 : nil }
        let at = asks ?? match(host, port, .tcp, rules, state.mode)
        var events = rules.prefix(at ?? rules.count).indices.map { i in
            JSONValue.object([
                "event": .string("rule"), "rule": .number(Double(i)),
                "result": .string(rules[i]["disabled"] == .bool(true) ? "skipped" : "missed"),
            ])
        }
        var record: [String: JSONValue] = [
            "destination": .string("\(host):\(port ?? "443")"), "mode": .string(state.mode), "network": .string("tcp"),
        ]
        if let asks {
            events.append(.object(["event": .string("requested"), "rule": .number(Double(asks)), "need": .string("resolve")]))
            record["pending"] = .string("resolve")
            record["trace"] = .object(["events": .array(events)])
            return .object(record)
        }
        var decision: [String: JSONValue] = ["rule": at.map { .number(Double($0)) } ?? .null]
        if let at { events.append(.object(["event": .string("rule"), "rule": .number(Double(at)), "result": .string("matched")])) }
        if let way = way(at, config) {
            var chain = [way]
            while chain.count < 8, let next = state.selectors[chain.last!] { chain.append(next) }
            record["route"] = .object(["outbound": .string(chain.last!), "chain": .array(chain.map(JSONValue.string))])
            decision["action"] = .object(["route": .string(way)])
        } else {
            decision["action"] = .object(["reject": .string(at.flatMap { rules[$0]["method"]?.stringValue } ?? "default")])
        }
        record["trace"] = .object(["decision": .object(decision), "events": .array(events)])
        return .object(record)
    }

    private func changes(from old: JSONValue, to new: JSONValue, _ state: RuntimeState) -> [RouteChange] {
        let flows = [Methods.flowsList.name, "\(Methods.flowsList.name).closed"].flatMap { response($0, as: FlowList.self)?.flows ?? [] }
        return flows.compactMap { flow in
            let (host, port) = HostPort.split(flow.domain.map { "\($0):\(HostPort.split(flow.destination).port ?? "443")" } ?? flow.destination)
            func outcome(_ config: JSONValue) -> RouteOutcome {
                let rules = Profile.rules(config)
                let at = Self.match(host, port, flow.network, rules, state.mode)
                let way = Self.way(at, config)
                return RouteOutcome(
                    name: at.flatMap { rules[$0]["name"]?.stringValue }, outbound: way,
                    reject: way == nil ? .default : nil, rule: at.map(UInt64.init))
            }
            let (before, after) = (outcome(old), outcome(new))
            guard before.outbound != after.outbound else { return nil }
            return RouteChange(
                after: after, before: before, destination: flow.destination, domain: flow.domain, flow: flow.id, network: flow.network,
                scope: flow.state == .closed ? .closed : .active)
        }
    }

    /// The way of the rule at `at`, or of what no rule matches; nil for one that blocks.
    private static func way(_ at: Int?, _ config: JSONValue) -> String? {
        guard let at else { return Profile.final(config) }
        return Profile.rules(config)[at]["to"]?.stringValue
    }

    /// The first rule all of whose conditions hold. What the sample cannot judge does not, nor does
    /// the address of a name, which it never finds in any network.
    static func match(_ host: String, _ port: String?, _ network: Network, _ rules: [JSONValue], _ mode: String) -> Int? {
        rules.firstIndex { holds($0, host, port, network, mode) == true }
    }

    /// Whether all of a rule's conditions hold; nil where only the address of `host` can tell.
    private static func holds(_ rule: JSONValue, _ host: String, _ port: String?, _ network: Network, _ mode: String) -> Bool? {
        guard case .object(let fields) = rule, rule["disabled"] != .bool(true) else { return false }
        let met: [Bool?] = fields.filter { !["name", "to", "action", "method"].contains($0.key) }.map { key, value in
            let wanted = value.arrayValue?.map(RuleText.text) ?? [RuleText.text(value)]
            switch key {
            case "domain": return wanted.contains(host)
            case "domain_suffix": return wanted.contains { host == $0 || host.hasSuffix("." + $0) }
            case "domain_keyword": return wanted.contains { host.contains($0) }
            case "mode": return wanted.contains(mode)
            case "network": return wanted.contains(network.rawValue)
            case "port": return port.map(wanted.contains) == true
            case "ip_cidr": return Reroute.isIP(host) ? wanted.contains { $0 == host || $0.hasPrefix(host + "/") } : nil
            case "any":
                let one = (value.arrayValue ?? []).map { holds($0, host, port, network, mode) }
                return one.contains(true) ? true : one.contains(nil) ? nil : false
            case "not": return holds(value, host, port, network, mode).map(!)
            default: return false
            }
        }
        return met.isEmpty || met.contains(false) ? false : met.contains(nil) ? nil : true
    }
}
