import Foundation
import RivuletControl

extension LogEvent {
    /// The line as the page shows it: from its event, else as written.
    public static func of(_ entry: LogEntry) -> LogEvent {
        guard let event = entry.event, let shown = render(event) else {
            return LogEvent(kind: .other, parts: [.text(entry.message)])
        }
        return shown
    }

    // MARK: Words

    private static func peer(_ name: String) -> Part { .link(name, .peer(name)) }

    /// A word of the table's `word` family: `mode.rule`, `tailscale_state.running`.
    static func word(_ prefix: String, _ raw: String) -> String { TextTable.text(.word, "\(prefix).\(raw)") }

    /// The reason code a flow error's category stands for (`refused` is `outbound.connect_refused`).
    private static let errorCodes = ["refused": "connect_refused", "dns": "dns_failed"]

    /// A flow error's category, as the kernel writes it (`timeout`, `io (connection reset)`),
    /// in the words of the matching `outbound.*` reason.
    static func errorWord(_ category: String) -> String {
        let head = category.split(separator: " ").first.map(String.init) ?? category
        return TextTable.phrase(.reason, "outbound.\(errorCodes[head] ?? head)") ?? category
    }

    /// Who did it, as the kernel records it: the apps name themselves `macOS App`, the command
    /// line `rivulet …` or `SIGHUP`; a change an account made over HTTP carries `account` and
    /// came from the panel.
    static func who(_ actor: String?, account: String? = nil) -> String? {
        if let account, !account.isEmpty { return L("面板") }
        // The source says it already: the provider's update brought it.
        guard let actor, !actor.isEmpty, actor != "managed provider" else { return nil }
        if actor == "App" || actor.hasSuffix(" App") { return "App" }
        if actor.hasPrefix("rivulet ") || actor == "SIGHUP" { return L("命令行") }
        if actor == "startup" { return L("启动") }
        if actor == "expiry" { return L("到期") }
        if actor.hasPrefix("rollback to ") { return L("回滚") }
        if let agent = AgentChangeText.agent(actor) { return agent }
        return actor
    }

    /// Where a configuration generation came from: its history source, else who applied it.
    static func origin(_ c: ConfigChange) -> String? {
        switch c.source?.rawValue {
        case "startup", "startup_changed": L("启动")
        case "managed_update": TextTable.text(.objectKind, "subscription")
        case "conversion": L("导入")
        case "device": L("本机设置")
        case "write": who(c.actor, account: c.account) ?? L("写入文件")
        case "profile_switch": L("切换配置")
        case "rollback": L("回滚")
        case "takeover", "hand_back": ConfigText.source(c.source)
        case "overlay_added", "overlay_removed", "overlay_expired": word("state_store", "overlays")
        default: who(c.actor, account: c.account)
        }
    }

    /// What became of a temporary change, by what it is for.
    private static func temporary(_ key: String, _ o: Overlay) -> [Part] {
        guard let note = o.note, !note.isEmpty else { return parts(.event, "\(key)/unnamed", ["id": "\(o.id)"]) }
        guard key == "overlay_added" else { return parts(.event, key, ["note": note]) }
        guard let end = o.expiresAtMs, end > o.createdAtMs else { return parts(.event, "\(key)/lasting", ["note": note]) }
        return parts(.event, key, ["note": note, "duration": duration(end - o.createdAtMs)])
    }

    private static func by(_ actor: String?, _ account: String?) -> [Part] {
        who(actor, account: account).map { [.text(" · \($0)")] } ?? []
    }

    private static func reason(_ r: Reason, _ message: String? = nil) -> String {
        ReasonText.text(r.code, r.params, message: message ?? r.code.rawValue)
    }

    /// `a` then `b`, a space between when `a` ends in a letter or digit of the Latin alphabet
    /// (`foo_bar 读不了`, `运行状态读不了`).
    static func glue(_ a: String, _ b: String) -> String {
        guard let last = a.unicodeScalars.last, last.isASCII, last.properties.isAlphabetic || ("0"..."9").contains(last) || last == "_" else {
            return a + b
        }
        return a + " " + b
    }

    /// The table's event phrase of `key`, filled.
    private static func said(
        _ kind: Kind, _ key: String, _ args: [String: String] = [:], links: [String: Link] = [:], inline: [String: [Part]] = [:],
        fields: [Field] = []
    ) -> LogEvent {
        LogEvent(kind: kind, parts: parts(.event, key, args, links: links, inline: inline), fields: fields)
    }

    // MARK: Events

    /// The sentence for `event`; nil for the kinds that never come as a log line.
    static func render(_ event: Event) -> LogEvent? {
        switch event.payload {
        case .fakeipChanged(let r):
            return said(.dns, "fakeip_changed", ["reason": reason(r.code, r.params, r.code.rawValue)])
        case .flowOpened(let flow):
            return said(
                .node, "flow_opened", ["destination": flow.destination, "outbound": flow.route.outbound],
                links: ["outbound": .outbound(flow.route.outbound)],
                fields: f((L("来源"), flow.source), (L("入站"), flow.inbound), (L("连接"), "#\(flow.id)")))
        case .flowClosed(let end):
            return said(
                .node, "flow_closed", ["id": "\(end.id)", "outbound": end.route.outbound], links: ["outbound": .outbound(end.route.outbound)],
                fields: f(
                    (word("side", "upload"), bytes(end.uploadedBytes)), (word("side", "download"), bytes(end.downloadedBytes)),
                    (L("错误"), end.error.map { reason(end.code, end.params, $0) })))
        case .flowRejected(let r):
            return said(
                .node, "flow_rejected", ["destination": r.destination],
                fields: f((L("来源"), r.source), (L("入站"), r.inbound), (L("原因"), reason(r.code, r.params, r.reason))))
        case .configApplied(let c):
            let from = origin(c).map { [Part.text(" · \($0)")] } ?? []
            return LogEvent(
                kind: .config, parts: parts(.event, "config_applied", [:]) + from,
                fields: f((L("发起"), who(c.actor, account: c.account)), (L("账户"), c.account)))
        case .profileChanged(let p):
            return said(.config, "profile_changed", ["name": p.name])
        case .profileListChanged:
            return said(.config, "profile_list_changed")
        case .agentChanges:
            return said(.config, "agent_changes")
        case .linkChanged:
            return said(.config, "link_changed")
        case .linkViewed(let v):
            return said(.config, "link_viewed", ["device": v.name, "viewer": v.viewer ?? ""])
        case .followChanged(let s):
            var args = ["device": s.source.deviceName ?? "", "profile": s.source.profile]
            guard let p = s.problem else { return said(.config, "follow_changed", args) }
            args["reason"] = reason(p.code, p.params, p.error)
            return said(.config, "follow_changed/problem", args)
        case .componentError(let e):
            let word = errorWord(e.category)
            return said(
                .node, "component_error", ["name": e.name, "error": e.code.flatMap { ReasonText.phrase($0, e.params ?? [:]) } ?? word],
                links: ["name": .outbound(e.name)], fields: f((L("目标"), e.target)))
        case .componentRebuilt(let r):
            let why = f((L("原因"), reason(r.code, r.params, r.reason)))
            let args = ["name": r.name]
            switch r.kind {
            case "outbound": return said(.node, "component_rebuilt", args, links: ["name": .outbound(r.name)], fields: why)
            case "rule_set": return said(.ruleSet, "component_rebuilt", args, links: ["name": .ruleSet(r.name)], fields: why)
            case let k where k.hasPrefix("dns"): return said(.dns, "component_rebuilt", args, fields: why)
            default: return said(.system, "component_rebuilt", args, fields: why)
            }
        case .selectorChanged(let s):
            let replaced = s.replaced.map { [Part.text(L(" · %@ 已不在", $0))] } ?? []
            let line = parts(.event, "selector_changed", ["group": s.group, "member": s.member], links: ["group": .outbound(s.group), "member": .outbound(s.member)])
            return LogEvent(kind: .node, parts: line + replaced)
        case .groupSwitched(let s):
            if s.network == .udp, s.member == nil, let code = s.code {
                return LogEvent(kind: .node, parts: [.text(reason(code, s.params, s.group))])
            }
            let member = s.member ?? L("无")
            var links: [String: Link] = ["group": .outbound(s.group)]
            if let m = s.member { links["member"] = .outbound(m) }
            if let p = s.previous { links["previous"] = .outbound(p) }
            let line = parts(
                .event, s.previous == nil ? "group_switched" : "group_switched/from",
                ["group": s.group, "previous": s.previous ?? "", "member": member, "reason": word("group_switch_reason", s.reason.rawValue)],
                links: links)
            return LogEvent(kind: .node, parts: line + (s.network == .udp ? [.text(" · UDP")] : []))
        case .latencyTested(let r):
            let links: [String: Link] = ["outbound": .outbound(r.outbound)]
            if let e = r.error {
                return said(
                    .node, "latency_tested/failed", ["outbound": r.outbound], links: links,
                    fields: f((L("原因"), reason(e.code, e.params, e.message)), (L("网址"), r.url)))
            }
            let ms = r.unifiedMs ?? r.coldMs
            return said(
                .node, "latency_tested", ["outbound": r.outbound, "latency": ms.map { "\($0) \(Format.msUnit)" } ?? ""], links: links,
                fields: f((L("新连接"), r.coldMs.map { "\($0) \(Format.msUnit)" }), (L("网址"), r.url)))
        case .ruleSetUpdated(let tag):
            return said(.ruleSet, "rule_set_updated", ["tag": tag], links: ["tag": .ruleSet(tag)])
        case .ruleSetFailed(let r):
            let key = ["empty": "rule_set_failed/empty", "previous": "rule_set_failed/previous"][r.fallback.rawValue] ?? "rule_set_failed"
            return said(.ruleSet, key, ["tag": r.name], links: ["tag": .ruleSet(r.name)], fields: f((L("原因"), reason(r.code, r.params, r.error))))
        case .subscriptionUpdated(let c):
            func count(_ n: some BinaryInteger) -> String { n > 0 ? "\(n)" : "" }
            return said(.node, "subscription_updated", ["name": c.name, "added": count(c.added), "removed": count(c.removed), "renamed": count(c.renamed)])
        case .subscriptionFailed(let r):
            return said(.node, "subscription_failed", ["name": r.name], fields: f((L("原因"), reason(r.code, r.params, r.error))))
        case .managedFailed(let r):
            return said(.config, "managed_failed", fields: f((L("原因"), reason(r.code, r.params, r.error))))
        case .managedPending(let p):
            return said(.config, "managed_pending", fields: f((L("原因"), reason(p.code, p.params, p.reason))))
        case .modeChanged(let m):
            let line = parts(.event, "mode_changed", ["previous": word("mode", m.previous), "mode": word("mode", m.mode)])
            return LogEvent(kind: .config, parts: line + by(m.actor, m.account), fields: f((L("账户"), m.account)))
        case .captureChanged(let c):
            let have = CaptureLook.label(c.status.actual)
            // Standing by, nothing is wanted.
            let want = (c.status.standby ? have : nil) ?? CaptureLook.label(c.status.desired)
            let key = have == nil || have == want ? "capture_changed" : "capture_changed/differs"
            return said(
                .system, key, ["desired": want, "actual": have ?? ""],
                fields: f((L("原因"), c.status.reason.map { reason(c.status.code, c.status.params, $0) })))
        case .overlayAdded(let o):
            return LogEvent(kind: .config, parts: temporary("overlay_added", o) + by(o.actor, o.account), fields: f((L("账户"), o.account)))
        case .overlayRemoved(let o):
            return LogEvent(kind: .config, parts: temporary("overlay_removed", o) + by(o.actor, o.account), fields: f((L("账户"), o.account)))
        case .overlayExpired(let o):
            return LogEvent(kind: .config, parts: temporary("overlay_expired", o), fields: [])
        case .overlayInvalidated(let i):
            return LogEvent(kind: .config, parts: temporary("overlay_invalidated", i.overlay), fields: f((L("原因"), reason(i.code, i.params, i.reason))))
        case .stateProblem(let p):
            return stateProblem(p)
        case .configProblem(let p):
            return configProblem(p)
        case .resourceProblem(let p):
            return resourceProblem(p)
        case .routingProblem(let p):
            return routingProblem(p)
        case .systemProblem(let p):
            return systemProblem(p)
        case .controlProblem(let p):
            return controlProblem(p)
        case .routesChanged(let r):
            return routesChanged(r)
        case .socketFailed(let r):
            return LogEvent(kind: .system, parts: [.text(reason(r.code, r.params, TextTable.text(.event, "socket_failed")))])
        case .systemResumed(let r):
            return said(
                .system, "system_resumed", ["slept": duration(r.sleptMs)],
                fields: f((L("此前短睡"), r.shortSleeps > 0 ? L("%@ 次", r.shortSleeps) : nil)))
        case .networkChanged(let n):
            guard let network = n.network else { return said(.system, "network_changed/offline") }
            return said(.system, "network_changed", ["network": NetworkNames.label(network)], links: ["network": .network(network.id)])
        case .observationAdded(let o), .observationCleared(let o):
            let started = if case .observationAdded = event.payload { true } else { false }
            return observation(o, started: started)
        case .memoryReclaimed(let m):
            return said(.system, "memory_reclaimed", ["freed": bytes(m.freedBytes)])
        case .insightFindingStarted(let finding):
            return insight(finding, ended: false)
        case .insightFindingEnded(let finding):
            return insight(finding, ended: true)
        case .attentionRaised(let item), .attentionUpdated(let item):
            let key = if case .attentionRaised = event.payload { "attention_raised" } else { "attention_updated" }
            return attention(key, item)
        case .attentionResolved(let r):
            let words = AttentionWords.of(r)
            return said(
                attentionKind(r.payload.kind), "attention_resolved", ["ended": TextTable.text(.conclusionEnd, r.ended.rawValue)],
                inline: ["headline": words.headline])
        case .lifecycle(let step):
            return lifecycle(step)
        case .tailscaleStatus(let s):
            return said(
                .tailscale, "tailscale_status", ["name": s.name, "state": word("tailscale_state", s.state.rawValue), "peers": "\(s.peers.count)"],
                fields: f((L("错误"), s.error.map { reason(s.code, s.params, $0) })))
        case .taildropReceived(let r):
            return said(
                .tailscale, "taildrop_received", ["from": r.from, "filename": r.filename], links: ["from": .peer(r.from)],
                fields: f((L("大小"), bytes(r.size))))
        case .taildropSending(let s):
            let key = ["done", "failed", "canceled"].contains(s.state.rawValue) ? "taildrop_sending/\(s.state.rawValue)" : "taildrop_sending"
            return said(
                .tailscale, key, ["target": s.target, "filename": s.filename], links: ["target": .peer(s.target)],
                fields: f((L("大小"), bytes(s.size)), (L("原因"), s.error.map { reason(s.code, s.params, $0) })))
        case .conclusionStarted(let c):
            return conclusion("conclusion_started", c.kind, c.text, c.object, c.args)
        case .conclusionUpdated(let c):
            return conclusion("conclusion_updated", c.kind, c.text, c.object, c.args)
        case .conclusionEnded(let e):
            return conclusion("conclusion_ended", e.kind, e.text, e.object, e.args, ended: e.ended)
        case .traffic, .trafficTotal, .log, .networkNamed, .updateChanged, .unknown:
            return nil
        }
    }

    /// A conclusion's line, in the text table's words.
    private static func conclusion(
        _ event: String, _ kind: ConclusionKind, _ text: String, _ object: ConclusionObject, _ args: [String: String]?, ended: ConclusionEnd? = nil
    ) -> LogEvent {
        let category: Kind =
            switch object.kind {
            case .node, .group, .subscription: .node
            case .ruleSet: .ruleSet
            case .endpoint: .tailscale
            default: .system
            }
        return said(
            category, event, ["ended": ended.map { TextTable.text(.conclusionEnd, $0.rawValue) } ?? ""],
            inline: ["headline": ConclusionText.headlineParts(ConclusionText.key(kind.rawValue, text: text), args ?? [:])])
    }

    // MARK: Problems

    /// A file in the state directory, as a sentence names it.
    static func store(_ s: StateStore, name: String?) -> String {
        switch (s, name) {
        case (.subscriptionRetry, let name?): L("%@ %@ 的重试时间", TextTable.text(.objectKind, "subscription"), name)
        case (.ruleSetRetry, let name?): L("%@ %@ 的重试时间", TextTable.text(.objectKind, "rule_set"), name)
        default: TextTable.phrase(.word, "state_store.\(s.rawValue)") ?? s.rawValue
        }
    }

    private static func stateProblem(_ p: StateProblem) -> LogEvent {
        let what = store(p.store, name: p.name)
        let text: String
        var fields = f((L("错误"), p.error))
        switch p.problem {
        case .unreadable:
            text = p.entry.map { L("临时修改 %@ 读不了，已忽略", $0) } ?? glue(what, L("读不了，已忽略"))
        case .unsupportedVersion:
            text = p.version.map { glue(what, L("是第 %@ 版格式，已忽略", $0)) } ?? glue(what, L("读不了，已忽略"))
            fields = []
        case .saveFailed:
            text = glue(what, L("没能保存"))
        case .unknown(let raw):
            text = L("%@：%@", what, raw)
        }
        return LogEvent(kind: .system, parts: [.text(text)], fields: fields)
    }

    private static func configProblem(_ p: ConfigProblem) -> LogEvent {
        func config(_ text: String, _ fields: [Field] = []) -> LogEvent { LogEvent(kind: .config, parts: [.text(text)], fields: fields) }
        switch p {
        case .filesNotReloaded(let e): return config(L("本地文件没能重新读取，沿用上一版"), f((L("错误"), e.error)))
        case .expiryFailed(let e): return config(L("到期的临时修改没能移除，稍后重试"), f((L("错误"), e.error)))
        case .profileFallback(let fb):
            let text =
                switch fb.cause {
                case .unreadable: L("保存的配置选择读不了，改用默认配置")
                case .invalidName: L("保存的配置名无效，改用默认配置")
                case .missing: L("配置%@已不在，改用默认配置", fb.profile.map { " \($0) " } ?? "")
                case .unknown(let raw): L("%@，改用默认配置", raw)
                }
            return config(text, f((L("错误"), fb.error), (L("删除失败"), fb.removeError)))
        case .conversionSkipped(let c): return config(L("配置 %@ 不是有效的 JSONC，转换时跳过", c.profile))
        case .deviceDiffers(let d): return config(L("配置 %@ 的本机设置和 %@ 不同，没有保留", d.profile, d.selected))
        case .serviceDeviceKept(let s): return config(L("沿用服务的本机设置，配置 %@ 里的没有保留", s.profile))
        case .unknown(let kind, _): return config(L("Rivulet：%@", kind))
        }
    }

    private static func resourceProblem(_ p: ResourceProblem) -> LogEvent {
        switch p {
        case .rulesSkipped(let r):
            let skipped = r.skipped.values.reduce(0, +)
            let each = r.skipped.sorted { $0.key < $1.key }.map { "\($0.key) \($0.value)" }.joined(separator: L("、"))
            return LogEvent(
                kind: .ruleSet, parts: [.text(TextTable.text(.objectKind, "rule_set") + " "), ruleSet(r.name), .text(L(" 跳过 %@ 条", skipped))],
                fields: f((L("识别"), L("%@ 条", r.recognized)), (L("跳过"), each), (L("忽略 no-resolve"), r.noResolve > 0 ? "\(r.noResolve)" : nil)))
        case .nodesSkipped(let n):
            return LogEvent(
                kind: .node, parts: [.text(L("订阅 %@ 跳过 %@ 个节点 · %@", n.name, n.count, Cleaning.skipReason(n.cause)))],
                fields: f((L("例子"), n.example)))
        case .cacheUnusable(let c):
            let fields = f((L("原因"), reason(c.reason)), (L("错误"), c.error))
            switch c.resource {
            case .ruleSet:
                return LogEvent(
                    kind: .ruleSet, parts: [.text(TextTable.text(.objectKind, "rule_set") + " "), ruleSet(c.name ?? ""), .text(L(" 缓存不能用，重新完整下载"))], fields: fields)
            case .serviceCatalog:
                return LogEvent(kind: .system, parts: [.text(L("服务目录缓存不能用，重新下载"))], fields: fields)
            case .unknown(let raw):
                return LogEvent(kind: .system, parts: [.text(glue(raw, L("缓存不能用，重新下载")))], fields: fields)
            }
        case .cacheRestored(let c):
            return LogEvent(
                kind: .ruleSet, parts: [.text(TextTable.text(.objectKind, "rule_set") + " "), ruleSet(c.name), .text(L(" 已重新完整下载"))], fields: f((L("原因"), reason(c.reason))))
        case .serviceCatalogFailed(let s):
            return LogEvent(kind: .system, parts: [.text(L("服务目录更新失败，稍后重试"))], fields: f((L("原因"), reason(s.reason, s.error))))
        case .serviceCatalogUrl(let u):
            return LogEvent(kind: .system, parts: [.text(L("服务目录地址无效"))], fields: f((L("地址"), u.url), (L("错误"), u.error)))
        case .unknown(let kind, _):
            return LogEvent(kind: .system, parts: [.text(L("Rivulet：%@", kind))])
        }
    }

    private static func routingProblem(_ p: RoutingProblem) -> LogEvent {
        switch p {
        case .flowLimit(let l):
            return LogEvent(kind: .system, parts: [.text(L("连接数到了上限 %@，拒绝新连接", l.limit))])
        case .resolveFailed(let r):
            return LogEvent(kind: .dns, parts: [.text(L("分流时解析 %@ 失败", r.name))], fields: f((L("原因"), reason(r.reason, errorWord(r.category)))))
        case .udpUnsupported(let u):
            return LogEvent(kind: .node, parts: [out(u.outbound), .text(L(" 不支持 UDP，丢弃发往 %@ 的数据包", u.destination))])
        case .udpFailed(let u):
            return LogEvent(
                kind: .node, parts: [.text(L("UDP 发不出去，丢弃发往 %@ 的数据包", u.destination))], fields: f((L("原因"), errorWord(u.category))))
        case .directRetry(let d):
            return LogEvent(
                kind: .system, parts: [.text(L("%@ 失败，直连再试一次", d.request))],
                fields: f((L("原因"), reason(ReasonCode(rawValue: d.cause), nil, d.cause))))
        case .dnsSelfAnswer(let d):
            return LogEvent(kind: .dns, parts: [.text(L("当前网络 DNS 答了隧道地址 %@，已拒绝", d.address))])
        case .unknown(let kind, _):
            return LogEvent(kind: .system, parts: [.text(L("Rivulet：%@", kind))])
        }
    }

    private static func systemProblem(_ p: SystemProblem) -> LogEvent {
        func system(_ text: String, _ fields: [Field] = []) -> LogEvent { LogEvent(kind: .system, parts: [.text(text)], fields: fields) }
        switch p {
        case .leftoverReverted(let l): return system(L("已撤销上次遗留的系统改动"), f((L("改动"), l.change)))
        case .leftoverFailed(let l): return system(L("上次遗留的系统改动没能撤销"), f((L("改动"), l.change), (L("错误"), l.error)))
        case .pfReferenceKept: return system(L("pf 的启用引用可能留到重启"))
        case .systemProxyFailed(let e): return system(L("没能设置系统代理"), f((L("错误"), e.error)))
        case .systemProxyRestoreFailed(let e): return system(L("没能恢复系统代理"), f((L("错误"), e.error)))
        case .bypassRoutesFailed(let e): return system(L("没能设置绕开 TUN 的路由"), f((L("错误"), e.error)))
        case .blockWhenDownFailed(let e): return system(L("没能设置崩溃时断网"), f((L("错误"), e.error)))
        case .redemptionRoutesFailed(let e): return system(L("FakeIP 退场路由没能更新"), f((L("错误"), e.error)))
        case .batchIoDisabled(let b):
            let what =
                switch b.socket {
                case .tun: b.interface.flatMap { $0.isEmpty ? nil : $0 } ?? "TUN"
                case .quic: "QUIC"
                case .unknown(let raw): raw
                }
            return system(L("%@ 改为逐包收发", what), f((L("调用"), b.operation), (L("错误"), b.error)))
        case .routingLoop(let l):
            return system(
                L("自己的连接绕回 TUN 入站 %@，已丢弃", l.inbound), f((L("协议"), l.network.uppercased()), (L("来源"), l.source), (L("目标"), l.destination)))
        case .unknown(let kind, _): return system(L("Rivulet：%@", kind))
        }
    }

    private static func controlProblem(_ p: ControlProblem) -> LogEvent {
        func system(_ text: String, _ fields: [Field] = []) -> LogEvent { LogEvent(kind: .system, parts: [.text(text)], fields: fields) }
        switch p {
        case .httpFailed(let h):
            return system(h.kept ? L("控制接口的 HTTP 端口没能更改，沿用原端口") : L("控制接口的 HTTP 端口没能启动"), f((L("错误"), h.error)))
        case .unixUserUnknown(let u): return system(L("本机用户 %@ 不存在，不能用控制接口", u.user), f((L("错误"), u.error)))
        case .certificateKept(let c): return system(L("HTTP 端口 %@ 的证书读不了，沿用当前证书", c.listen), f((L("错误"), c.error)))
        case .plaintext(let p): return system(L("HTTP 端口 %@ 对外开放，没有 TLS", p.listen))
        case .unknown(let kind, _): return system(L("Rivulet：%@", kind))
        }
    }

    /// Addresses joined with `、`, `全局 IPv6` when there is one, `无` for none.
    static func addresses(_ list: [String]?, globalIpv6: Bool) -> String {
        let items = (list ?? []) + (globalIpv6 ? [L("全局 IPv6")] : [])
        return items.isEmpty ? L("无") : items.joined(separator: L("、"))
    }

    private static func routesChanged(_ r: RoutesChange) -> LogEvent {
        let closed = r.closed > 0 ? L("%@ 条", r.closed) : nil
        let text: String
        var fields: [Field] = []
        switch r.change {
        case .interface:
            text =
                switch (r.previous?.name, r.current?.name) {
                case (let before?, let now?) where before == now: TextTable.text(.event, "routes_changed/gateway", ["interface": now])
                case (let before?, let now?): L("默认网卡从 %@ 换成 %@", before, now)
                case (nil, let now?): L("默认网卡换成 %@", now)
                case (let before?, nil): L("默认网卡 %@ 断开", before)
                case (nil, nil): L("默认网卡断开")
                }
            fields = f((L("网关"), r.current?.gateway), (L("关闭连接"), closed))
        case .address:
            text = r.current.map { L("%@ 的地址变了", $0.name) } ?? L("默认网卡的地址变了")
            fields = f(
                (L("之前"), addresses(r.previousAddresses, globalIpv6: r.previousGlobalIpv6)),
                (L("现在"), addresses(r.addresses, globalIpv6: r.globalIpv6)), (L("关闭连接"), closed))
        case .reported:
            text = L("系统报告网络变化")
        case .unknown(let raw):
            text = L("Rivulet：%@", raw)
        }
        return LogEvent(kind: .system, parts: [.text(text)], fields: fields)
    }

    private static func observation(_ o: PathObservation, started: Bool) -> LogEvent {
        let fact: String =
            switch o.fact {
            case .captivePortal: "captive_portal"
            case .suspectDns: "suspect_dns"
            case .quicUnreachable: "quic_unreachable"
            case .mtuBlackhole: "mtu_blackhole"
            default: "ipv6_unreachable"
            }
        var node: String?
        if case .node(let n) = o.path { node = n.tag }
        let kind: Kind = fact == "suspect_dns" ? .dns : node == nil ? .system : .node
        let line = parts(.event, started ? "observation_added" : "observation_cleared", ["fact": TextTable.text(.conclusion, fact)])
        return LogEvent(kind: kind, parts: line + (node.map { [.text(" · "), out($0)] } ?? []))
    }

    private static func insight(_ finding: InsightFinding, ended: Bool) -> LogEvent {
        var subject: [Part] = [.link(finding.network, .network(finding.network))]
        var kind = Kind.system
        if let cause = finding.cause {
            switch cause.kind.rawValue {
            case "outbound":
                if let o = cause.outbound {
                    subject = HomeLayers.causeKey(finding).map { parts(.word, $0, [:], inline: ["outbound": [out(o)]]) } ?? [out(o)]
                    kind = .node
                }
            case "service":
                if let s = cause.service { subject = [.link(cause.siteName ?? ServiceLabel.label(s), .service(s))] }
            case "local_network":
                subject = [.text(HomeLayers.subject(finding))]
            case "dns":
                subject = [.link(finding.network, .network(finding.network)), .text(" DNS")]
            default: break
            }
        }
        let slower = (finding.slowerStages ?? []).map { stage($0.rawValue) }
        let failing = (finding.failureStages ?? []).map { stage($0.rawValue) }
        let fields = f(
            (TextTable.text(.conclusion, "slower"), slower.joined(separator: L("、"))), (L("失败"), failing.joined(separator: L("、"))),
            (L("依据"), RivuletLanguage.current.count(.groups, finding.evidence.count)))
        if ended {
            return said(kind, "insight_finding_ended", ["end": HomeLayers.endLabel(finding)], inline: ["subject": subject], fields: fields)
        }
        let states = finding.states.map(HomeLayers.stateName).joined(separator: L("、"))
        let at = (slower.isEmpty ? failing : slower).joined(separator: L("、"))
        let line = parts(.event, "insight_finding_started", ["states": states], inline: ["subject": subject])
        return LogEvent(kind: kind, parts: line + (at.isEmpty ? [] : [.text(" · \(at)")]), fields: fields)
    }

    /// Where a line about an item of kind `kind` goes in the log.
    private static func attentionKind(_ kind: String) -> Kind {
        switch kind {
        case "node_down", "group_down", "node_slow", "subscription_expiring", "subscription_expired", "subscription_quota_low", "subscription_used_up": .node
        case "rule_set_empty": .ruleSet
        case "tailscale_needs_login", "tailscale_needs_approval": .tailscale
        case "managed_failed": .config
        default: .system
        }
    }

    /// What holds, in the words the notifications use (``AttentionWords``).
    private static func attention(_ key: String, _ item: AttentionItem) -> LogEvent {
        let words = AttentionWords.of(item)
        let line = parts(.event, key, [:], inline: ["headline": words.headline])
        return LogEvent(
            kind: attentionKind(item.payload.kind), parts: line + (words.detail.map { [.text(" · \($0)")] } ?? []),
            fields: words.fields + f((L("通知"), item.quiet == true ? L("之前提示过，不弹") : nil)))
    }

    private static func lifecycle(_ step: Lifecycle) -> LogEvent {
        func system(_ text: String, _ fields: [Field] = []) -> LogEvent { LogEvent(kind: .system, parts: [.text(text)], fields: fields) }
        switch step {
        case .started(let s):
            return system(L("Rivulet %@ 启动", s.build), f((L("配置文件"), s.config), (L("控制接口"), s.controlSocket)))
        case .stopping(let s): return system(L("收到 %@，正在停止", s.signal))
        case .stopped: return system(L("已停止"))
        case .draining(let d): return system(L("等 %@ 条连接结束", d.open), f((L("最多等"), L("%@ 秒", d.timeoutS))))
        case .closingFlows(let c):
            let why =
                switch c.cause.rawValue {
                case "timeout": L("等待超时")
                case "handover_timeout": L("交接等待超时")
                default: c.signal.map { L("收到 %@", $0) } ?? L("收到信号")
                }
            return system(L("%@，关掉剩下的 %@ 条连接", why, c.open))
        case .tookOver: return system(L("接手完成，开始接受连接"))
        case .handedOver: return system(L("交接完成，连接都已结束"))
        case .reloadIgnored: return system(L("已交接给新进程，忽略重新读取"))
        case .reloading(let r): return LogEvent(kind: .config, parts: [.text(L("重新读取配置"))], fields: f((L("配置文件"), r.config)))
        case .reloaded: return LogEvent(kind: .config, parts: [.text(L("重新读取配置"))])
        case .reloadFailed(let r):
            let why =
                switch r.cause.rawValue {
                case "read": TextTable.text(.reason, "resource.read")
                case "invalid": L("配置有错")
                default: L("应用失败")
                }
            let keep = r.keeping == nil ? "" : L("，沿用原配置")
            return LogEvent(kind: .config, parts: [.text(L("重新读取配置失败：%@%@", why, keep))], fields: f((L("配置文件"), r.config), (L("错误"), r.error)))
        case .upgradeStarting(let u): return system(L("开始升级"), f((L("新程序"), u.binary)))
        case .upgradeSpawned(let u): return system(L("新进程已启动"), f((L("进程"), "\(u.pid)")))
        case .upgradeTookOver(let u):
            return system(
                L("升级完成 · %@", u.build),
                f((L("用时"), "\(u.elapsedMs) \(Format.msUnit)"), (L("待结束连接"), "\(u.draining)"), (L("其中 TUN"), "\(u.tun)"), (L("最多等"), L("%@ 秒", u.drainTimeoutS))))
        case .upgradeFailed(let u): return system(L("升级失败，本进程继续运行"), f((L("错误"), u.error)))
        case .upgradeResumed: return system(L("升级没有完成，本进程继续运行"))
        case .updateRestarting(let u): return system(L("新内核不能原地交接，改为重启"), f((L("原因"), u.error)))
        case .handoverTunMissing(let h): return system(L("交接来的 TUN 入站 %@ 已不在配置里", h.inbound))
        case .handoverUnconfirmed(let h): return system(L("没能通知旧进程接手完成"), f((L("错误"), h.error)))
        case .controlStopped(let c): return system(c.error == nil ? L("控制接口已停止") : L("控制接口出错，停止运行"), f((L("错误"), c.error)))
        case .logLevelChanged(let l):
            return system(L("日志级别从%@换成%@", LogBuffer.label(l.from), LogBuffer.label(l.to)))
        case .noSleepNotification(let n): return system(L("收不到睡眠通知，改看时钟"), f((L("原因"), n.reason)))
        case .networkWatchLimited(let n): return system(L("没有 TUN 入站时察觉不到网络变化"), f((L("原因"), n.error)))
        case .unknown(let kind, _): return system(L("Rivulet：%@", kind))
        }
    }
}

/// One row of the logs page: an event and the entries that said it, a run of the same
/// level, kind and sentence in a row folded into one, shown at the latest.
public struct LogLine: Identifiable, Equatable, Sendable {
    /// Oldest first.
    public var entries: [LogEntry]
    public var event: LogEvent
    /// The first entry's: stays while the run grows.
    public var id: UInt64 { entries[0].seq }
    public var last: LogEntry { entries[entries.count - 1] }
    public var count: Int { entries.count }
    public var level: LogLevel { last.level }

    public init(entries: [LogEntry], event: LogEvent) {
        self.entries = entries
        self.event = event
    }

    public static func fold(_ items: [(LogEntry, LogEvent)]) -> [LogLine] {
        var out: [LogLine] = []
        for (entry, event) in items {
            if let l = out.last, l.level == entry.level, l.event.kind == event.kind, l.event.text == event.text {
                out[out.count - 1].entries.append(entry)
                out[out.count - 1].event = event
            } else {
                out.append(LogLine(entries: [entry], event: event))
            }
        }
        return out
    }

    /// The kernel's lines, as a reader pastes them: `2026-12-11 15:30:02 WARN …`.
    public static func rawText(_ entries: [LogEntry]) -> String {
        entries.map(raw).joined(separator: "\n")
    }

    public static func raw(_ e: LogEntry) -> String {
        "\(stamp(e.timeMs)) \(e.level.rawValue.uppercased()) \(e.message)"
    }

    static func stamp(_ ms: UInt64) -> String {
        let f = DateFormatter()
        f.dateFormat = "yyyy-MM-dd HH:mm:ss"
        return f.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }
}

/// The logs page's rows: lines, with a date before the first line of each day other than
/// today's first.
public enum LogRow: Identifiable, Equatable, Sendable {
    case day(Date)
    case line(LogLine)

    public var id: String {
        switch self {
        case .day(let d): "d\(Int(d.timeIntervalSince1970))"
        case .line(let l): Self.id(line: l.id)
        }
    }

    /// The row of a line, to scroll to: a lazy list finds one it has not made only by this.
    public static func id(line: UInt64) -> String { "l\(line)" }

    /// The line of a row, by its identifier; nil for a day's.
    public static func line(id: String) -> UInt64? { id.first == "l" ? UInt64(id.dropFirst()) : nil }

    public static func rows(_ lines: [LogLine], ms: (LogLine) -> UInt64 = { $0.last.timeMs }, now: Date = Date(), calendar: Calendar = .current) -> [LogRow] {
        var out: [LogRow] = []
        var current: Date?
        let today = calendar.startOfDay(for: now)
        for l in lines {
            let day = calendar.startOfDay(for: Date(timeIntervalSince1970: Double(ms(l)) / 1000))
            if day != current {
                // Today needs no heading unless an earlier day came before it.
                if current != nil || day != today { out.append(.day(day)) }
                current = day
            }
            out.append(.line(l))
        }
        return out
    }

    /// `12月10日 星期三`, `今天`.
    public static func title(_ day: Date, now: Date = Date(), calendar: Calendar = .current) -> String {
        if calendar.isDate(day, inSameDayAs: now) { return L("今天") }
        let f = DateFormatter()
        f.locale = RivuletLanguage.current.locale
        f.dateFormat = calendar.isDate(day, equalTo: now, toGranularity: .year) ? L("M月d日 EEEE") : L("yyyy年M月d日 EEEE")
        return f.string(from: day)
    }
}
