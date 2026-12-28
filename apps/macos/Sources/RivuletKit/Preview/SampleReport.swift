import Foundation
import RivuletControl

/// The insight window's sample cases, for screenshots, tests and walks.
public enum ReportScenario: String, CaseIterable, Sendable {
    /// A node slower than usual now, a site that fails, and a week of past problems.
    case slow
    /// Nothing wrong, now or before.
    case calm
    /// Hundreds of nodes, long names, connections to hundreds of sites.
    case many
    /// A kernel that has seen nothing yet.
    case empty
}

extension SampleKernel {
    /// Answers as in `scenario` from now on: the live connections, the last 10 days and the
    /// problems in them, all from the same made-up day.
    public func showReport(_ scenario: ReportScenario, now: Date = Date()) {
        showInsight(.calm, now: now)
        let day = SampleDay(scenario, now: now)
        for (method, value) in day.connections() { respond(method, with: value) }
        respond(Methods.networkList.name, with: [Self.homeNetwork, SampleDay.office])
        lock.withLock { report = day }
        if var state = response(Methods.stateGet.name, as: RuntimeState.self) {
            state.groups["proxy"] = GroupStatus(inUse: true, kind: .selector, manual: true, members: day.nodes, tcp: day.main, udp: day.main)
            state.selectors["proxy"] = day.main
            respond(Methods.stateGet.name, with: state)
        }
    }

    /// One second of the sample's connections: who downloads changes, most stay still.
    public func moveReport(_ second: UInt64, at now: Date = Date()) {
        guard let day = lock.withLock({ report }) else { return }
        let flows = day.moves(second)
        let point = TrafficPoint(
            downloadedBytes: flows.reduce(0) { $0 + $1.downloadRate }, intervalMs: 1000, timeMs: UInt64(now.timeIntervalSince1970 * 1000) / 1000 * 1000,
            uploadedBytes: flows.reduce(0) { $0 + $1.uploadRate })
        push(.traffic(TrafficSample(flows: flows, point: point)))
        push(.trafficTotal(point))
    }

    static func answer(_ day: SampleDay, _ params: some Encodable) -> (any Sendable)? {
        switch params {
        case let q as InsightOverviewQuery: day.overview(q)
        case let q as InsightProblemsQuery: InsightProblems(atMs: day.now, problems: day.problems(q.networkId))
        case let q as InsightProblemQuery: day.problem(q.id) ?? RpcError(code: ErrorCode.notFound, message: "no such problem")
        case let q as InsightSitesQuery: day.sites(q)
        case let q as InsightSiteQuery: day.site(q)
        case let q as InsightOutboundUsageQuery: day.outbounds(q)
        case let q as InsightOriginsQuery: day.origins(q)
        case let q as InsightAppsQuery: day.app(q)
        case let q as FlowPage where q.scope == .closed && q.untilMs != nil: day.closed(q)
        default: nil
        }
    }
}

extension SampleKernel {
    /// What it tells from days of records: the nodes that failed all week, and a report to send.
    static func kept(_ params: Any, at now: Date = Date()) -> (any Sendable)? {
        let ms = InsightInterval.ms(now)
        switch params {
        case is InsightNodesQuery:
            let gone = "airport/US 01"
            let lost = InsightNodeVerdict(attempts: 18, days: 6, kind: .longFailing, networks: [.init(attempts: 18, days: 6, network: homeNetwork.id)])
            let node = InsightNodeProfile(flows: .init(attempts: 6, succeeded: 0), outbound: gone, subscription: "airport",
                                          tests: .init(attempts: 12, succeeded: 0), verdict: lost)
            func day(_ ms: UInt64) -> String { String(Date(timeIntervalSince1970: Double(ms) / 1000).ISO8601Format().prefix(10)) }
            return InsightNodes(atMs: ms, nodes: [node], sinceDay: day(ms - 6 * 86_400_000),
                                suggestions: [InsightNodeSuggestion(nodes: [gone], step: .exclude("^US 01$"), subscription: "airport")], untilDay: day(ms))
        case let q as InsightReportQuery:
            let keep = q.keep ?? []
            let header: [String: Any] = [
                "at_ms": ms, "since_ms": q.sinceMs ?? 0, "until_ms": q.untilMs ?? ms, "keep": keep.map(\.rawValue), "records": ["node": 1],
                "categories": InsightReportPreview.categories.map { ["category": $0.rawValue, "kept": keep.contains($0), "values": 1] as [String: Any] },
            ]
            guard let data = try? JSONSerialization.data(withJSONObject: ["kind": "report", "report": header], options: .sortedKeys) else { return nil }
            let tag = keep.contains(.nodes) ? "tokyo-naive" : "node_1"
            return InsightReport(lines: [String(decoding: data, as: UTF8.self), #"{"kind":"node","node":{"outbound":"\#(tag)"}}"#])
        default: return nil
        }
    }
}

/// One made-up day behind every answer, so what one view says another says too.
struct SampleDay: Sendable {
    /// Put together as the kernel does it (`crates/engine/src/data/sites.txt`); called what the
    /// site calls itself, as far as its home page was read, else by its domain.
    struct Site: Sendable {
        let key: String
        let name: String?
        let hosts: [String]
        let app: Int
        let exit: String
        let flows: Int
        /// Megabytes of 24 hours, down and up.
        let down, up: Double
        /// From this far to the site and its answer, in milliseconds.
        let site, processing: Double
        var failed = 0
        var udp = false
        /// A host of its that never answers, as a statistics host that is blocked, while the site works.
        var silent: String?
    }

    static let office = NetworkIdentity(gateway: "10.0.0.1", id: "n-office", kind: .wifi, name: "公司", nameSource: .user, wifiName: "office")
    static let apps: [(key: String, name: String)] = [
        ("com.apple.Safari", "Safari"), ("com.apple.TV", "TV"), ("com.apple.Terminal", "终端"), ("com.apple.Music", "音乐"),
        ("com.apple.AppStore", "App Store"), ("com.apple.mail", "邮件"),
    ]

    /// A phone's network extension is not told which app opened a connection.
    #if os(iOS)
    static let namesApps = false
    #else
    static let namesApps = true
    #endif

    let scenario: ReportScenario
    let now: UInt64
    let nodes: [String]
    let main: String
    let rows: [Site]
    static let hour: UInt64 = 3_600_000, minute: UInt64 = 60_000

    init(_ scenario: ReportScenario, now date: Date) {
        self.scenario = scenario
        now = UInt64(date.timeIntervalSince1970 * 1000)
        let main = scenario == .many ? "🇯🇵 日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x" : "tokyo-naive"
        self.main = main
        let few = [main, "tokyo-snell6", "hk-naive", "sg-naive", "us-naive"]
        let nodes = scenario == .many ? few + (1...360).map { "香港 \(String(format: "%03d", $0)) · IEPL 专线 | 倍率 \($0 % 4 + 1)x" } : few
        self.nodes = nodes
        let bad = scenario == .slow
        var rows = [
            Site(key: "youtube.com", name: "YouTube", hosts: ["www.youtube.com", "rr3---sn-example.googlevideo.com", "i.ytimg.com"], app: 0, exit: main, flows: 23, down: 14_950, up: 400, site: 39, processing: 88, udp: true),
            Site(key: "netflix.com", name: "Netflix", hosts: ["www.netflix.com", "ipv4-c001.nflxvideo.net"], app: 1, exit: main, flows: 12, down: 9_010, up: 82, site: 58, processing: 89),
            Site(key: "github.com", name: "GitHub", hosts: ["github.com", "api.github.com"], app: 2, exit: main, flows: 31, down: 3_170, up: 400, site: 108, processing: 87, failed: bad ? 13 : 0),
            Site(key: "google.com", name: nil, hosts: ["www.google.com"], app: 0, exit: main, flows: 19, down: 1_290, up: 196, site: 31, processing: 69),
            Site(key: "gstatic.com", name: nil, hosts: ["fonts.gstatic.com"], app: 0, exit: main, flows: 6, down: 140, up: 9, site: 30, processing: 41),
            Site(key: "discord.com", name: "Discord", hosts: ["gateway.discord.gg", "cdn.discordapp.com"], app: 0, exit: main, flows: 11, down: 614, up: 113, site: 80, processing: 87, failed: bad ? 3 : 0),
            Site(key: "bilibili.com", name: nil, hosts: ["upos-sz-mirrorali.bilivideo.com", "api.bilibili.com", "www.bilibili.com"], app: 0, exit: "direct", flows: 16, down: 6_250, up: 96, site: 24, processing: 28, silent: "data.bilibili.com"),
            Site(key: "apple.com", name: nil, hosts: ["configuration.apple.com", "swscan.apple.com"], app: 4, exit: "direct", flows: 23, down: 4_480, up: 90, site: 22, processing: 26),
            Site(key: "icloud.com", name: "iCloud", hosts: ["gateway.icloud.com"], app: 4, exit: "direct", flows: 12, down: 220, up: 1_040, site: 22, processing: 26),
            Site(key: "qq.com", name: nil, hosts: ["short.weixin.qq.com"], app: 0, exit: "direct", flows: 13, down: 510, up: 290, site: 18, processing: 22),
            Site(key: "tencent.com", name: nil, hosts: ["mmbiz.qpic.cn"], app: 0, exit: "direct", flows: 5, down: 210, up: 20, site: 18, processing: 22),
            Site(key: "telegram.org", name: "Telegram", hosts: ["web.telegram.org"], app: 0, exit: "tokyo-snell6", flows: 13, down: 980, up: 140, site: 44, processing: 31, udp: true),
            Site(key: "chatgpt.com", name: "ChatGPT", hosts: ["chatgpt.com", "ab.chatgpt.com"], app: 2, exit: "hk-naive", flows: 8, down: 210, up: 36, site: 52, processing: 260),
            Site(key: "example.org", name: nil, hosts: ["news.example.org"], app: 0, exit: "direct", flows: 6, down: 96, up: 4, site: 150, processing: 40),
        ]
        if scenario == .many {
            rows += (1...300).map { i in
                Site(key: "a-rather-long-site-name-\(i).example.com", name: nil, hosts: ["cdn-\(i).edge.a-rather-long-site-name-\(i).example.com"], app: i % 6,
                     exit: nodes[i % nodes.count], flows: 1 + i % 5, down: 40 / Double(i), up: 4 / Double(i), site: 30 + Double(i % 90), processing: 20)
            }
        }
        self.rows = scenario == .empty ? [] : rows
    }

    // MARK: Times

    /// When the slow stretch began: 38 minutes ago.
    var began: UInt64 { now - 38 * Self.minute }
    func usual(_ exit: String) -> Double {
        switch exit {
        case main: 74
        case "direct": 0
        case "hk-naive": 45
        case "tokyo-snell6": 70
        default: 60 + Double(exit.utf8.reduce(0) { ($0 + Int($1)) % 90 })
        }
    }
    func trip(_ exit: String) -> Double { exit == main && scenario == .slow ? 310 : usual(exit) }
    func condition(_ exit: String) -> InsightCondition { exit == main && scenario == .slow ? .slow : .fine }
    func condition(_ site: Site) -> InsightCondition { scenario != .slow || site.exit != main ? .fine : site.failed > 5 ? .failing : .slow }
    func time(_ value: Double, _ usual: Double, samples: UInt64 = 64) -> InsightMeasure {
        InsightMeasure(enough: true, nowMs: value, samples: samples, usualHighMs: usual * 1.3, usualLowMs: usual * 0.85, usualMs: usual)
    }

    // MARK: Traffic

    /// A day's shape, so that the bars of any period add up to its total.
    private func weight(_ start: UInt64, _ length: UInt64) -> Double {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        let hour = Double(calendar.component(.hour, from: Date(timeIntervalSince1970: Double(start) / 1000)))
        let base = hour < 7 ? 0.05 : 0.35 + 0.65 * exp(-pow((hour - 21.5) / 3.4, 2)) + 0.25 * exp(-pow((hour - 11) / 2.2, 2))
        let wobble = 0.72 + 0.28 * sin(Double(start / 900_000) * 1.7) + 0.2 * sin(Double(start / 900_000) * 0.61)
        return max(0.01, base * wobble) * Double(length)
    }

    private var total: (down: Double, up: Double) { rows.reduce((0, 0)) { ($0.0 + $1.down * 1_048_576, $0.1 + $1.up * 1_048_576) } }
    private func share(_ since: UInt64, _ until: UInt64) -> Double { Double(until - since) / 86_400_000 }

    func overview(_ q: InsightOverviewQuery) -> InsightOverview {
        let until = q.untilMs ?? now, since = q.sinceMs ?? until - 24 * Self.hour
        let length = (until - since) / UInt64(q.bars ?? 96)
        // On the clock, as the kernel's are: the last one is still filling.
        let first = since - since % (5 * Self.minute), count = (until - first + length - 1) / length
        let weights = (0..<count).map { weight(first + $0 * length, length) }
        let sum = weights.reduce(0, +), scale = share(since, until) * (q.networkId == Self.office.id ? 0.2 : 1)
        let ways = Dictionary(grouping: rows, by: \.exit).mapValues { $0.reduce((0.0, 0.0)) { ($0.0 + $1.down, $0.1 + $1.up) } }
        let whole = total
        let bars = weights.enumerated().map { i, w -> InsightBar in
            let part = w / sum * scale
            let down = UInt64(whole.down * part), up = UInt64(whole.up * part)
            let outbounds = ways.map { exit, mb in
                InsightOutboundBytes(downloadedBytes: UInt64(mb.0 * 1_048_576 * part), outbound: exit, uploadedBytes: UInt64(mb.1 * 1_048_576 * part))
            }.sorted { $0.downloadedBytes > $1.downloadedBytes }
            return InsightBar(downloadedBytes: down, durationMs: length, outbounds: outbounds, startMs: first + UInt64(i) * length, uploadedBytes: up)
        }
        return InsightOverview(
            apps: UInt64(Set(rows.map(\.app)).count), atMs: now, bars: rows.isEmpty ? bars.map { InsightBar(downloadedBytes: 0, durationMs: $0.durationMs, startMs: $0.startMs, uploadedBytes: 0) } : bars,
            downloadedBytes: bars.reduce(0) { $0 + $1.downloadedBytes }, flows: UInt64(rows.reduce(0) { $0 + $1.flows } * 40),
            flowsKeptSinceMs: now - 6 * Self.hour, outbounds: UInt64(ways.count),
            router: InsightRouter(atMs: now - 20_000, latestMs: 3.1, state: .measured, time: time(3.1, 3.4)),
            sinceMs: first, sites: UInt64(rows.count), untilMs: until, uploadedBytes: bars.reduce(0) { $0 + $1.uploadedBytes })
    }

    private func usage(_ site: Site, share: Double = 1) -> InsightSiteUsage {
        let flows = UInt64(Double(site.flows * 40) * share)
        return InsightSiteUsage(
            condition: condition(site), downloadedBytes: UInt64(site.down * 1_048_576 * share), failed: UInt64(site.failed), flows: flows, outbound: site.exit,
            problem: condition(site) == .fine ? nil : 1,
            response: site.flows < 3 ? InsightMeasure(enough: false, samples: UInt64(site.flows))
                : time(trip(site.exit) + site.site + site.processing, usual(site.exit) + site.site + site.processing),
            site: SiteKey(key: site.key, name: site.name), uploadedBytes: UInt64(site.up * 1_048_576 * share))
    }

    func sites(_ q: InsightSitesQuery) -> InsightSites {
        let until = q.untilMs ?? now, since = q.sinceMs ?? until - 24 * Self.hour
        let list = rows.filter { q.outbound == nil || $0.exit == q.outbound }.sorted {
            let a = condition($0) != .fine, b = condition($1) != .fine
            return a != b ? a : $0.down > $1.down
        }.map { usage($0, share: share(since, until)) }
        return InsightSites(atMs: now, sinceMs: since, sites: Array(list.prefix(Int(q.limit ?? 100))), total: UInt64(list.count), untilMs: until)
    }

    func site(_ q: InsightSiteQuery) -> (any Sendable)? {
        guard let site = rows.first(where: { s in s.key == q.site || s.hosts.contains { $0.hasSuffix(q.site) } }) else {
            return RpcError(code: ErrorCode.notFound, message: "no such site")
        }
        let others = site.exit == "direct" ? [] : nodes.filter { $0 != site.exit }.prefix(4)
        let ways = [site.exit] + others
        let outbounds = ways.enumerated().map { i, exit -> InsightSiteOutbound in
            // One was never used for the site: nothing to say of it.
            let known = i < 3
            let usual = usual(exit), trip = trip(exit)
            return InsightSiteOutbound(
                condition: condition(exit), current: i == 0 ? true : nil, downloadedBytes: 0, failed: i == 0 ? UInt64(site.failed) : 0,
                failures: i == 0 && site.failed > 0 ? [InsightFailures(flows: UInt64(site.failed), stage: .connect)] : nil,
                flows: UInt64(known ? site.flows * (i == 0 ? 40 : 3) : 0), outbound: exit,
                response: known ? time(trip + site.site + site.processing, usual + site.site + site.processing) : InsightMeasure(enough: false, samples: 0),
                segments: known ? [segment(.node, trip, usual), segment(.site, site.site, site.site * 0.98), segment(.processing, site.processing, site.processing)]
                    .filter { exit != "direct" || $0.leg != .node } : nil,
                udp: exit == "sg-naive" ? false : exit == "hk-naive" ? true : nil, uploadedBytes: 0)
        }
        let app = Self.apps[site.app]
        return InsightSiteDetail(
            apps: !Self.namesApps ? [] : [InsightAppBytes(downloadedBytes: UInt64(site.down * 1_048_576), flows: UInt64(site.flows * 40), key: app.key, kind: .app, name: app.name, uploadedBytes: UInt64(site.up * 1_048_576))],
            atMs: now, domains: Array(Set(site.hosts.map { $0.split(separator: ".").suffix(2).joined(separator: ".") })).sorted(), group: site.exit == "direct" ? nil : "proxy", outbounds: outbounds, sinceMs: now - 24 * Self.hour,
            slowIn: condition(site) == .fine ? nil : .node, testTarget: "\(site.hosts[0]):443", testUrl: "https://\(site.hosts[0])/", untilMs: now, usage: usage(site))
    }

    private func segment(_ leg: InsightLeg, _ value: Double, _ usual: Double) -> InsightSegment {
        InsightSegment(enough: true, leg: leg, nowMs: value, samples: 64, usualHighMs: usual * 1.3, usualLowMs: usual * 0.85, usualMs: usual)
    }

    func outbounds(_ q: InsightOutboundUsageQuery) -> InsightOutboundUsage {
        let groups = Dictionary(grouping: rows, by: \.exit)
        let list = groups.filter { q.outbound == nil || $0.key == q.outbound }.map { exit, sites in
            InsightOutboundUse(
                condition: condition(exit), direct: exit == "direct" ? true : nil, downloadedBytes: sites.reduce(0) { $0 + UInt64($1.down * 1_048_576) },
                failed: sites.reduce(0) { $0 + UInt64($1.failed) }, flows: sites.reduce(0) { $0 + UInt64($1.flows * 40) }, outbound: exit,
                problem: condition(exit) == .fine ? nil : 1, sites: UInt64(sites.count),
                time: exit == "direct" ? time(24, 25) : time(trip(exit), usual(exit)), udp: exit == main ? false : true,
                uploadedBytes: sites.reduce(0) { $0 + UInt64($1.up * 1_048_576) })
        }.sorted { $0.downloadedBytes > $1.downloadedBytes }
        return InsightOutboundUsage(
            atMs: now, curve: q.outbound.flatMap { groups[$0] == nil ? nil : curve($0, since: now - 24 * Self.hour, until: now) },
            outbounds: list, sinceMs: now - 24 * Self.hour, untilMs: now)
    }

    /// Five-minute medians that step up when the slow stretch begins, with a gap overnight.
    private func curve(_ exit: String, since: UInt64, until: UInt64, slow: Range<UInt64>? = nil, by: Double = 310) -> InsightCurve {
        let step = 5 * Self.minute, base = usual(exit) == 0 ? 25 : usual(exit)
        let stretch = slow ?? (condition(exit) == .slow ? began..<now + 1 : now + 2..<now + 3)
        let points = stride(from: since / step * step, to: until, by: Int(step)).map { start -> InsightCurvePoint in
            let wave = 1 + 0.07 * sin(Double(start / step) * 1.3) + 0.05 * sin(Double(start / step) * 0.37)
            let quiet = until - since > 12 * Self.hour && (start / Self.hour) % 24 == (since / Self.hour + 8) % 24
            return InsightCurvePoint(durationMs: step, medianMs: quiet ? nil : (stretch.contains(start) ? by : base) * wave, startMs: start)
        }
        return InsightCurve(leg: exit == "direct" ? .site : .node, outbound: exit, points: points, usualHighMs: base * 1.3, usualLowMs: base * 0.85, usualMs: base)
    }

    func origins(_ q: InsightOriginsQuery) -> InsightOrigins {
        let until = q.untilMs ?? now, since = q.sinceMs ?? until - 24 * Self.hour, share = share(since, until)
        let mb = 1_048_576 * share
        func visited(_ site: Site) -> InsightOriginSite {
            InsightOriginSite(condition: condition(site), downloadedBytes: UInt64(site.down * mb), flows: UInt64(site.flows * 40),
                              site: SiteKey(key: site.key, name: site.name), uploadedBytes: UInt64(site.up * mb))
        }
        func origin(_ index: Int, _ sites: [Site]) -> InsightOrigin {
            let down: Double = sites.reduce(0) { $0 + $1.down }, up: Double = sites.reduce(0) { $0 + $1.up }
            let flows: Int = sites.reduce(0) { $0 + $1.flows }, failed: Int = sites.reduce(0) { $0 + $1.failed }
            let order = sites.sorted { $0.down > $1.down }
            return InsightOrigin(
                downloadedBytes: UInt64(down * mb), failed: UInt64(failed), flows: UInt64(Double(flows * 40) * share), key: Self.apps[index].key,
                kind: .app, name: Self.apps[index].name, sites: q.sites == true ? order.map(visited) : nil, uploadedBytes: UInt64(up * mb))
        }
        let list = Dictionary(grouping: rows, by: \.app).map { origin($0.key, $0.value) }.sorted { $0.downloadedBytes > $1.downloadedBytes }
        return InsightOrigins(atMs: now, origins: Self.namesApps ? Array(list.prefix(Int(q.limit ?? 100))) : [], sinceMs: since, supported: Self.namesApps, untilMs: until)
    }

    func app(_ q: InsightAppsQuery) -> InsightApps {
        let sites = rows.filter { Self.apps[$0.app].key == q.app }
        let down = sites.reduce(0) { $0 + $1.down } * 1_048_576, up = sites.reduce(0) { $0 + $1.up } * 1_048_576
        let first = now / Self.hour * Self.hour - 23 * Self.hour
        let weights = (0..<24).map { weight(first + UInt64($0) * Self.hour, Self.hour) }, sum = weights.reduce(0, +)
        let series = weights.enumerated().map { i, w in
            InsightAppPoint(counts: InsightCounts(downloadedBytes: UInt64(down * w / sum), failed: 0, flows: 10, uploadedBytes: UInt64(up * w / sum)),
                            daily: false, startMs: first + UInt64(i) * Self.hour)
        }
        return InsightApps(apps: [], atMs: now, series: q.app == nil ? nil : series, sinceMs: first, supported: true,
                           unknown: InsightCounts(downloadedBytes: 0, failed: 0, flows: 0, uploadedBytes: 0), untilMs: now)
    }

    // MARK: Problems

    func problems(_ network: String?) -> [InsightProblem] {
        guard scenario == .slow || scenario == .many else { return [] }
        let home = SampleKernel.homeNetwork.id
        func at(_ daysAgo: Int, _ hour: Int, _ minute: Int) -> UInt64 {
            let calendar = Calendar.current
            let day = calendar.date(byAdding: .day, value: -daysAgo, to: Date(timeIntervalSince1970: Double(now) / 1000)) ?? .distantPast
            return UInt64((calendar.date(bySettingHour: hour, minute: minute, second: 12, of: day) ?? day).timeIntervalSince1970 * 1000)
        }
        func measure(_ leg: InsightLeg, _ outbound: String?, _ value: Double, _ usual: Double, slow: Bool = false) -> InsightProblemMeasure {
            InsightProblemMeasure(enough: true, leg: leg, nowMs: value, outbound: outbound, samples: 60, slow: slow ? true : nil, usualHighMs: usual * 1.3, usualLowMs: usual * 0.85, usualMs: usual)
        }
        func hit(_ keys: [String], _ condition: InsightCondition, failed: UInt64 = 0) -> [InsightProblemSite] {
            keys.compactMap { key in rows.first { $0.key == key } }.map { site in
                InsightProblemSite(condition: condition, failed: failed, flows: max(failed, UInt64(site.flows)), response: time(310 + site.site + site.processing, usual(site.exit) + site.site + site.processing),
                                   site: SiteKey(key: site.key, name: site.name))
            }
        }
        func apps(_ list: [(Int, Double)]) -> [InsightAppBytes]? {
            !Self.namesApps ? nil : list.map { InsightAppBytes(downloadedBytes: UInt64($1 * 1_048_576), flows: 40, key: Self.apps[$0].key, kind: .app, name: Self.apps[$0].name, uploadedBytes: UInt64($1 * 52_000)) }
        }
        var out: [InsightProblem] = []
        if scenario == .slow {
            out.append(InsightProblem(
                apps: apps([(0, 640), (1, 410), (2, 38)]), downloadedBytes: 1_141 * 1_048_576, id: 1, kind: .slow, lastMs: now, level: .tellsWhy,
                measures: [measure(.node, main, 310, 74, slow: true), measure(.node, "hk-naive", 45, 46), measure(.node, "tokyo-snell6", 70, 69)], networkId: home,
                object: ConclusionObject(kind: .node, name: main), sites: hit(["youtube.com", "netflix.com", "github.com", "google.com", "discord.com"], .slow), sitesTotal: 5,
                slowIn: .node, startedMs: began, uploadedBytes: 64 * 1_048_576))
        }
        let evening = at(1, 21, 10), long = "日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x"
        out += [
            InsightProblem(
                apps: apps([(3, 2_100), (0, 900)]), downloadedBytes: 3_310 * 1_048_576, end: .recovered, endedMs: evening + 42 * Self.minute, id: 2, kind: .slow, lastMs: evening + 42 * Self.minute, level: .tellsWhy,
                measures: [measure(.router, nil, 86, 4, slow: true), measure(.broadband, "direct", 131, 26, slow: true), measure(.node, main, 168, 74, slow: true)],
                networkChangedMs: evening - 70_000, networkId: home,
                object: ConclusionObject(kind: .network, name: home), sites: hit(["youtube.com", "netflix.com", "bilibili.com"], .slow), sitesTotal: 3, slowIn: .router,
                startedMs: evening, uploadedBytes: 180 * 1_048_576),
            InsightProblem(
                downloadedBytes: 21 * 1_048_576, end: .recovered, endedMs: at(1, 18, 33) + 9_000, id: 3, kind: .switched, lastMs: at(1, 18, 33) + 9_000, level: .handled, networkId: home,
                object: ConclusionObject(kind: .group, name: "auto"), sites: hit(["google.com"], .fine), sitesTotal: 1, startedMs: at(1, 18, 33),
                switch: InsightSwitch(failures: 3, from: "sg-naive", group: "auto", to: "hk-naive"), uploadedBytes: 1_048_576),
            InsightProblem(
                downloadedBytes: 260 * 1_048_576, end: .recovered, endedMs: at(1, 10, 28) + 23 * Self.minute, id: 4, kind: .slow, lastMs: at(1, 10, 28) + 23 * Self.minute, level: .tellsWhy,
                measures: [measure(.node, "tokyo-snell6", 262, 69, slow: true), measure(.node, "hk-naive", 47, 46)], networkId: home,
                object: ConclusionObject(kind: .node, name: "tokyo-snell6"), sites: hit(["telegram.org"], .slow), sitesTotal: 1, slowIn: .node, startedMs: at(1, 10, 28), uploadedBytes: 9 * 1_048_576),
            // Too brief to be told of: in no list.
            InsightProblem(
                downloadedBytes: 1_048_576, end: .recovered, endedMs: at(1, 9, 2) + 12_000, id: 9, kind: .slow, lastMs: at(1, 9, 2) + 12_000, level: .recordOnly, networkId: home,
                object: ConclusionObject(kind: .site, name: "chatgpt.com"), site: SiteKey(key: "chatgpt.com", name: "ChatGPT"), sites: hit(["chatgpt.com"], .slow), sitesTotal: 1,
                startedMs: at(1, 9, 2), uploadedBytes: 40_000),
            InsightProblem(
                downloadedBytes: 0, end: .recovered, endedMs: at(2, 16, 4) + 36 * Self.minute, id: 5, kind: .failing, lastMs: at(2, 16, 4) + 36 * Self.minute, level: .tellsWhy, networkId: home,
                object: ConclusionObject(kind: .site, name: "example.org"),
                outbounds: [InsightProblemOutbound(failed: 14, flows: 14, outbound: "direct"), InsightProblemOutbound(failed: 6, flows: 6, outbound: main)],
                site: SiteKey(key: "example.org"), sites: hit(["example.org"], .failing, failed: 20), sitesAffected: 1, sitesTotal: 1, startedMs: at(2, 16, 4), uploadedBytes: 40_000),
            InsightProblem(
                action: .dialIpv4, downloadedBytes: 900 * 1_048_576, end: .recovered, endedMs: at(2, 13, 40), id: 6, kind: .ipv6Unreachable, lastMs: at(2, 13, 40), level: .handled, networkId: home,
                object: ConclusionObject(kind: .network, name: home), sites: hit(["apple.com", "google.com"], .fine), sitesTotal: 2, startedMs: at(3, 9, 0), uploadedBytes: 30 * 1_048_576),
            InsightProblem(
                action: .portalDirect, downloadedBytes: 0, end: .cleared, endedMs: at(4, 9, 14), id: 7, kind: .captivePortal, lastMs: at(4, 9, 14), level: .needsYou, networkId: Self.office.id,
                object: ConclusionObject(kind: .network, name: Self.office.id), sitesTotal: 0, startedMs: at(4, 9, 12), uploadedBytes: 0),
            InsightProblem(
                downloadedBytes: 410 * 1_048_576, end: .notInUse, endedMs: at(16, 22, 2) + 29 * Self.minute, id: 8, kind: .slow, lastMs: at(16, 22, 2) + 29 * Self.minute, level: .tellsWhy,
                measures: [measure(.node, long, 402, 96, slow: true), measure(.node, "hk-naive", 44, 46)], networkId: home,
                object: ConclusionObject(kind: .node, name: long), sites: hit(["netflix.com"], .slow), sitesTotal: 1, slowIn: .node, startedMs: at(16, 22, 2), uploadedBytes: 12 * 1_048_576),
        ]
        return out.filter { network == nil || $0.networkId == network }
    }

    func problem(_ id: UInt64) -> InsightProblemDetail? {
        guard let problem = problems(nil).first(where: { $0.id == id }) else { return nil }
        let end = problem.endedMs ?? now
        var curve: InsightCurve?
        if problem.kind == .slow, let slow = problem.measures?.first(where: { $0.slow == true }) {
            curve = self.curve(slow.outbound ?? "router", since: problem.startedMs - 35 * Self.minute, until: min(now, end + 30 * Self.minute),
                               slow: problem.startedMs..<end, by: slow.nowMs ?? 300)
            curve?.leg = slow.leg
            if slow.leg == .router {
                curve?.outbound = nil
                curve?.usualMs = 4
                curve?.usualLowMs = 3
                curve?.usualHighMs = 7
                let points = curve?.points ?? []
                curve?.points = points.map { p in
                    var p = p
                    if !(problem.startedMs..<end).contains(p.startMs) { p.medianMs = p.medianMs.map { $0 / 20 } }
                    return p
                }
            }
        }
        let kept = end >= now - 6 * Self.hour
        return InsightProblemDetail(curve: curve, flows: kept ? UInt64(flows.filter { covers($0, problem) }.count) : nil, problem: problem)
    }

    private func covers(_ f: Flow, _ problem: InsightProblem) -> Bool {
        guard let ended = f.endedMs, ended >= problem.startedMs, ended <= problem.endedMs ?? now else { return false }
        return problem.object.kind != .node || f.route.outbound == problem.object.name
    }

    // MARK: Connections

    private var flows: [Flow] {
        var out: [Flow] = []
        var id: UInt64 = 5000
        for (n, site) in rows.enumerated() {
            for i in 0..<site.flows {
                id += 1
                let silent = i % 4 == 3 ? site.silent : nil
                let failed = silent != nil || i % 2 == 0 && i / 2 < site.failed
                let active = !failed && i % 5 < 2
                // Spread over the last five minutes, the failed ones among them; a few older.
                let ago = UInt64(3_000 + (i * 37 + n * 11) % 280 * 1000) + (active && i % 10 == 0 ? 11 * Self.minute : 0)
                let host = silent ?? site.hosts[(i / 2) % site.hosts.count]
                let udp = site.udp && i % 3 == 0
                let app = Self.apps[site.app == 0 && i % 7 == 3 ? 2 : site.app]
                let direct = site.exit == "direct"
                let wobble = 1 + 0.12 * sin(Double(id))
                let node = trip(site.exit) * wobble, far = site.site * wobble
                var timing = FlowTiming(connectMs: direct ? far : node, firstDownloadMs: (direct ? 0 : node) + far + site.processing, handoffMs: node * 2,
                                        nodeRttMs: direct ? nil : node, processingMs: site.processing, resolveMs: 6, siteMs: far,
                                        wait: FlowWait(nodeMs: direct ? nil : node, processingMs: site.processing, siteMs: far))
                if n == 0, i == 4 {
                    // One that waited for its name.
                    let lookup = 1960.0
                    timing.routeDnsMs = lookup
                    timing.routingMs = lookup + 0.4
                    timing.handoffMs? += lookup
                    timing.firstDownloadMs? += lookup
                    timing.wait?.dnsMs = lookup
                    timing.slowIn = .dns
                }
                if failed { timing = FlowTiming(failedStage: silent == nil ? .connect : .confirm, resolveMs: 5) }
                let started = now - ago
                let ended = active ? nil : min(now - 1000, started + (failed ? 10_000 : 4_000 + UInt64(i % 6) * 9_000))
                let move = speed(id, 0)
                let bytes = active ? move.down * 40 + 24_000 + UInt64(i) * 91_000 : failed ? 0 : 6_000 + UInt64((i * 7919) % 5_400_000)
                out.append(Flow(
                    app: Self.namesApps ? app.key : nil, destination: "203.0.113.\(id % 200):443", destinationFamily: active ? nil : .ipv4, domain: host, domainSource: .request,
                    downloadRate: active ? move.down : 0, downloadedBytes: bytes,
                    end: ended == nil ? nil : FlowEndInfo(code: failed ? .outboundTimeout : .flowCompleted, reason: failed ? .error : .completed),
                    endedMs: ended, generation: 52, id: id, inbound: "tun-in", network: udp ? .udp : .tcp, networkId: SampleKernel.homeNetwork.id,
                    origin: Self.namesApps ? FlowOrigin(key: app.key, kind: .app, name: app.name) : FlowOrigin(key: "local", kind: .local),
                    process: Self.namesApps ? app.name : nil, registrableDomain: host.split(separator: ".").suffix(2).joined(separator: "."),
                    route: RouteSummary(outbound: site.exit, reason: direct ? "rule 2 (国内)" : "rule 3 (流媒体)",
                                        selectors: direct ? [] : [SelectorChoice(group: "proxy", member: site.exit)]),
                    sniff: udp ? ProtocolObservation(elapsedMs: 1, protocol: "quic") : ProtocolObservation(elapsedMs: 1, protocol: "tls"),
                    source: "198.18.0.1:\(40_000 + id % 20_000)", startedMs: started, state: active ? .established : .closed,
                    target: FlowTarget(host: host, key: host.split(separator: ".").suffix(2).joined(separator: "."), kind: .domain, site: SiteKey(key: site.key, name: site.name)),
                    timing: timing, uploadRate: active ? move.up : 0, uploadedBytes: bytes / 22 + 900))
            }
        }
        return out
    }

    /// One in five active connections moves something, and takes turns.
    private func speed(_ id: UInt64, _ second: UInt64) -> (down: UInt64, up: UInt64) {
        let turn = (id * 7 + second / 9) % 11
        guard turn < 3 else { return (0, 0) }
        let level = [2_400_000.0, 210_000, 18_000][Int(turn)]
        let down = level * (1 + 0.45 * sin(Double(second) * 0.9 + Double(id)))
        return (UInt64(down), UInt64(down / (turn == 2 ? 3 : 38)))
    }

    func moves(_ second: UInt64) -> [FlowTraffic] {
        flows.filter { $0.endedMs == nil }.compactMap { f in
            let move = speed(f.id, second)
            guard move.down > 0 else { return nil }
            return FlowTraffic(downloadRate: move.down, downloadedBytes: f.downloadedBytes + move.down * (second + 1), id: f.id, uploadRate: move.up,
                               uploadedBytes: f.uploadedBytes + move.up * (second + 1))
        }
    }

    func connections() -> [String: any Sendable] {
        let all = flows
        let open = all.filter { $0.endedMs == nil }, closed = all.filter { $0.endedMs != nil }.sorted { $0.endedMs ?? 0 > $1.endedMs ?? 0 }
        return [
            Methods.flowsList.name: FlowList(flows: open, total: UInt64(open.count)),
            "flows.list.closed": FlowList(flows: closed, total: UInt64(closed.count)),
            "flows.list.rejected": FlowList(flows: [], total: 0),
        ]
    }

    func closed(_ q: FlowPage) -> FlowList {
        let list = flows.filter { f in
            guard let end = f.endedMs, end >= q.sinceMs ?? 0, end < q.untilMs ?? .max else { return false }
            return (q.filter?.outbound == nil || f.route.outbound == q.filter?.outbound) && (q.filter?.service == nil || f.target?.site?.key == q.filter?.service)
        }.sorted { $0.endedMs ?? 0 > $1.endedMs ?? 0 }
        let page = list.dropFirst(Int(q.offset)).prefix(Int(q.limit))
        return FlowList(flows: Array(page), total: UInt64(list.count))
    }
}
