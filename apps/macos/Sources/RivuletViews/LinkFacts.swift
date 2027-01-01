import RivuletControl
import RivuletKit

/// What a connection's details list, in a fixed order so two records stay aligned. Never
/// infer HTTP requests from a flow or add overlapping timing measurements together.
package struct LinkFacts {
    package struct Field: Identifiable {
        package enum Value: Equatable {
            case point(LinkPoint)
            case text(String)
        }
        package let title: String
        package let value: Value?
        /// The other record's, when two are compared.
        package let other: Value?
        package let address: Bool
        package var id: String { title }
        package var changed: Bool {
            switch (value, other) {
            case (.point(let a), .point(let b)): a.id != b.id
            default: value != other
            }
        }
    }

    package struct Section: Identifiable {
        package enum Kind: Hashable {
            case route, metrics, stages, addresses

            package var rawValue: String {
                switch self {
                case .route: L("实际路径")
                case .metrics: L("本次连接")
                case .stages: L("分段与传输")
                case .addresses: L("网络与地址")
                }
            }
        }
        package let kind: Kind
        package let fields: [Field]
        package var id: Kind { kind }
    }

    private let primary: LinkInvestigation.Capture
    private let comparison: LinkInvestigation.Capture?
    package let sections: [Section]

    package init(_ primary: LinkInvestigation.Capture, comparison: LinkInvestigation.Capture?,
                 network: (String) -> String?, rule: (LinkTrace) -> LinkPoint = { $0.rule }) {
        self.primary = primary
        self.comparison = comparison
        func point(_ name: String, _ get: (LinkTrace) -> LinkPoint?) -> Field {
            Field(title: name, value: get(primary.trace).map { .point($0) },
                  other: comparison.flatMap { get($0.trace) }.map { .point($0) }, address: false)
        }
        func line(_ name: String, keep: Bool = false, address: Bool = false, _ get: (LinkInvestigation.Capture) -> String?) -> Field? {
            func read(_ item: LinkInvestigation.Capture) -> Field.Value? {
                get(item).flatMap { $0.isEmpty ? nil : .text($0) }
            }
            let a = read(primary), b = comparison.flatMap(read)
            return keep || a != nil || b != nil ? Field(title: name, value: a, other: b, address: address) : nil
        }
        let both = comparison != nil
        let groups = max(primary.trace.groups.count, comparison?.trace.groups.count ?? 0)
        var route: [Field?] = [both ? point(L("来源")) { $0.source } : nil, point(L("入口")) { $0.inlet }, point(L("命中规则"), rule)]
        for i in 0..<groups {
            route.append(point(i == 0 ? L("策略组") : i == 1 ? L("下级组") : L("下级组 %@", i)) { $0.groups.indices.contains(i) ? $0.groups[i] : nil })
        }
        route += [point(L("出口")) { $0.exit }, both ? point(L("目标")) { $0.host } : nil, line(L("协议")) { $0.trace.row.kindLine }]

        let metrics: [Field?] = [
            both ? line(L("结果")) { item in
                let trace = item.trace
                if trace.status == .failed { return FlowFacts.failureWords(trace.row, direct: trace.direct) }
                return trace.row.ending ?? trace.row.resultLabel
            } : nil,
            line(L("开始")) { Self.clock($0.trace.row.startedMs) },
            line(L("耗时")) { item in
                let row = item.trace.row
                guard let end = row.endedMs, end >= row.startedMs, !row.fellBack, row.tries.isEmpty else { return nil }
                return FlowFacts.duration(end - row.startedMs).text
            },
            line(InsightConnections.fallback) { $0.trace.row.fellBack ? Self.tried($0.trace.row) : nil },
            line(L("失败")) { $0.trace.row.fellBack ? nil : Self.tried($0.trace.row) },
            line(L("首字节"), keep: Self.wentOut(primary.trace)) { Self.ms($0.trace.row.timing?.firstDownloadMs) },
            line(TextTable.text(.word, "side.download")) { Self.moved($0.trace, \.downloaded) },
            line(TextTable.text(.word, "side.upload")) { Self.moved($0.trace, \.uploaded) },
        ]

        let stages: [Field?] = [
            // They follow one another and add up to the first byte.
            line(L("匹配规则")) { Self.ms($0.trace.row.timing?.wait?.routingMs) },
            line(InsightLeg.dns.title) { Self.ms($0.trace.row.timing?.wait?.dnsMs) },
            line(InsightLeg.node.title) { Self.ms($0.trace.row.timing?.wait?.nodeMs) },
            line(InsightLeg.site.title) { item in
                let timing = item.trace.row.timing
                return Self.ms(timing?.wait?.siteMs).map { (timing?.siteEstimated == true && !item.trace.direct ? "≈ " : "") + $0 }
            },
            line(InsightLeg.processing.title) { Self.ms($0.trace.row.timing?.wait?.processingMs) },
            line(FlowFacts.awaitsApp) { Self.ms($0.trace.row.timing?.wait?.appMs) },
            line(L("往返")) { Self.ms($0.trace.row.transfer?.path?.rttMs) },
            line(L("排队")) { item in
                guard let path = item.trace.row.transfer?.path else { return nil }
                if let value = path.queueMs { return Self.ms(value) }
                guard let measured = path.rttMs, let baseline = path.baseRttMs else { return nil }
                return Self.ms(max(0, measured - baseline)).map { "≈ " + $0 }
            },
            line(L("重传段")) { $0.trace.row.transfer?.path?.outRetransmitted.map { String($0) } },
            line(L("乱序段")) { $0.trace.row.transfer?.path?.inOutOfOrder.map { String($0) } },
        ]

        let addresses: [Field?] = [
            line(TextTable.text(.objectKind, "network")) { $0.trace.row.networkId.flatMap(network) },
            line(L("复用")) { item in
                let row = item.trace.row
                return row.timing?.reused.map { reused in
                    reused ? (row.detail?.session.map { L("会话 #%@", $0.id) } ?? L("已复用")) : L("新建")
                }
            },
            line(L("源地址"), address: true) { $0.trace.row.source },
            line(L("目的地址"), address: true) { $0.trace.row.destination },
            line(L("实际对端"), address: true) { $0.trace.row.detail?.remote },
            line("DNS") { item in
                item.trace.row.detail?.dns?.lookups?.map { lookup in
                    let address = (lookup.addresses ?? []).joined(separator: ", ")
                    return [lookup.queryType, lookup.server, address, Self.ms(lookup.elapsedMs),
                            lookup.cached == true ? L("缓存") : nil].compactMap { $0 }.joined(separator: "  ")
                }.joined(separator: "\n")
            },
        ]
        let timed = [primary.trace.row, comparison?.trace.row].compactMap { $0 }.contains { row in
            row.transfer?.path != nil || row.timing?.wait != nil
        }
        sections = [(Section.Kind.route, route), (.metrics, metrics), (.stages, timed ? stages : []), (.addresses, addresses)]
            .map { Section(kind: $0.0, fields: $0.1.compactMap { $0 }) }
            .filter { !$0.fields.isEmpty }
    }

    /// Whether anything of it left this device, whatever it is called.
    private static func wentOut(_ trace: LinkTrace) -> Bool { trace.status != .rejected && trace.row.kind != .rejected }

    private static func moved(_ trace: LinkTrace, _ bytes: KeyPath<FlowRow, UInt64>) -> String? {
        wentOut(trace) ? Format.bytes(Double(trace.row[keyPath: bytes])) : nil
    }

    private static func ms(_ value: Double?) -> String? { value.map { FlowFacts.ms($0).text } }

    /// Each of its tries, or from when to when where they are many.
    private static func tried(_ row: FlowRow) -> String? {
        guard row.tries.count > 8, let first = row.tries.first, let last = row.tries.last else {
            return row.tries.map { clock($0.atMs) + "  :" + $0.port }.joined(separator: "\n")
        }
        return "\(clock(first.atMs)) – \(clock(last.atMs))  \(row.times)"
    }

    package static func clock(_ ms: UInt64) -> String { TimelineRows.clock(ms, seconds: true, millis: true) }
}
