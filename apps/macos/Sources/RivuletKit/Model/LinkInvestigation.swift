import Foundation
import Observation
import RivuletControl

/// A saved query follows new arrivals. An evidence pin is one immutable
/// observation, never a retained frame or another live subscription.
@MainActor @Observable
package final class LinkInvestigation {
    package struct Watch: Identifiable, Codable {
        package let points: [LinkPoint]
        package var id: [LinkKey] { points.map(\.id) }
        package var title: String { points.map(\.title).joined(separator: " → ") }
    }

    package struct Capture: Identifiable, Sendable {
        package let trace: LinkTrace
        package let at: UInt64
        package var id: FlowRecord { trace.id }

        package init(trace: LinkTrace, at: UInt64) {
            self.trace = trace
            self.at = at
        }
    }

    private static let storageKey = "insight.linkWatches.v1"
    @ObservationIgnored private var preferences: UserDefaults?
    package private(set) var watches: [Watch] = []
    package private(set) var scenes: [Capture] = []
    package private(set) var filters: [LinkPoint] = []
    package private(set) var inspected: Capture?
    package private(set) var reference: Capture?
    package var axis = IndexAxis.source
    package var rank = Rank.count
    package var sort = Order.recent { didSet { if oldValue != sort { anchor = nil } } }
    package var anchor: FlowRecord?
    /// Whether the phone's controls stand over the list there.
    package var controls = true
    package private(set) var standing = Standing()
    /// The pointer is over the list: what is under it stays.
    @ObservationIgnored private var pointed = false
    private var trail: [Location] = []

    package enum Period: UInt64, CaseIterable {
        case minute = 60, five = 300, fifteen = 900

        package func bounds(_ end: UInt64) -> Range<UInt64> {
            (end - min(end, rawValue * 1000))..<end
        }
    }

    package enum IndexAxis: String, CaseIterable, Identifiable {
        case source, site, host, exit
        package var id: Self { self }

        package var title: String {
            switch self {
            case .source: TextTable.text(.objectKind, "app")
            case .site: TextTable.text(.objectKind, "site")
            case .host: L("目标")
            case .exit: L("出口")
            }
        }

        package var axis: LinkKey.Axis {
            switch self {
            case .source: .source
            case .site: .site
            case .host: .host
            case .exit: .exit
            }
        }
    }
    package enum Rank: Hashable, CaseIterable {
        case count, rate, bytes, name

        package var title: String {
            switch self {
            case .count: L("连接数")
            case .rate: L("实时速率")
            case .bytes: L("累计流量")
            case .name: L("名称")
            }
        }
    }
    package enum Order: CaseIterable, Hashable {
        case recent, ended, downRate, upRate, bytes, latency

        /// Follows what moves now, so the order would never rest by itself.
        package var live: Bool { self == .downRate || self == .upRate }

        package var label: String {
            switch self {
            case .recent: L("最近开始")
            case .ended: L("最近结束")
            case .downRate: L("下载速率")
            case .upRate: L("上传速率")
            case .bytes: L("累计流量")
            case .latency: L("首字节耗时")
            }
        }

    }

    /// The order a list sorted by rate was last put in. The numbers change every second; the
    /// rows move at most every `rest`, and not at all while someone points at one, reads one or
    /// has scrolled down.
    package struct Standing: Equatable {
        package static let rest: UInt64 = 3_000
        private var places: [FlowRecord: Int] = [:]
        private var listed: Narrowing?
        private var at: UInt64 = 0

        package init() {}

        /// The rows in their places, what came since behind them.
        package func ordered(_ rows: [LinkTrace], by speed: (LinkTrace) -> UInt64, for list: Narrowing) -> [LinkTrace] {
            let places = listed == list ? places : [:]
            func before(_ a: LinkTrace, _ b: LinkTrace) -> Bool {
                let x = speed(a), y = speed(b)
                if x != y { return x > y }
                if (a.status == .active) != (b.status == .active) { return a.status == .active }
                return a.row.startedMs != b.row.startedMs ? a.row.startedMs > b.row.startedMs : a.row.id > b.row.id
            }
            let known = rows.filter { places[$0.id] != nil }.sorted { places[$0.id] ?? 0 < places[$1.id] ?? 0 }
            return known + rows.filter { places[$0.id] == nil }.sorted(by: before)
        }

        /// Whether the rows may move at `now`.
        package func due(_ now: UInt64, for list: Narrowing, held: Bool) -> Bool {
            listed != list || !held && now >= at + Self.rest
        }

        mutating func take(_ rows: [FlowRecord], for list: Narrowing, at now: UInt64) {
            places = Dictionary(rows.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
            listed = list
            at = now
        }
    }

    /// The row that was at the top when new ones came above it while the list was held.
    @ObservationIgnored private var resting: FlowRecord?

    /// A list at its top stays there as rows come. While someone points at or reads one, the
    /// rows on screen stay instead, and the top is found again after.
    package func advance(from previous: FlowRecord?, to latest: FlowRecord?) {
        guard anchor == nil || anchor == previous || anchor == resting else { return resting = nil }
        if held {
            if anchor == nil { anchor = previous }
            resting = anchor
        } else {
            resting = nil
            anchor = latest
        }
    }

    package func pointed(_ inside: Bool, top: FlowRecord?) {
        pointed = inside
        if !held, let resting, anchor == resting { advance(from: resting, to: top) }
    }

    /// Something in the list is being pointed at or read.
    package var held: Bool { pointed || primary != nil }

    /// Puts a list sorted by rate in order again when it is time to; says whether it did.
    @discardableResult
    package func settle(_ pool: LinkPool, model: FlowGroupsModel, at now: UInt64) -> Bool {
        // Scrolled down it is read as well: it is put in order at the top again.
        let scrolled = anchor != nil && anchor != pool.visible.first?.id
        guard sort.live, paused == nil, standing.due(now, for: narrowing, held: held || scrolled) else { return false }
        let sort = sort
        let rows = Standing().ordered(pool.visible, by: { model.speed($0.row, sort) }, for: narrowing)
        standing.take(rows.map(\.id), for: narrowing, at: now)
        return true
    }

    package struct Traffic: Equatable, Sendable {
        package var down: UInt64 = 0, up: UInt64 = 0
    }

    private struct Location {
        let filters: [LinkPoint]
        let search: String
        let status: InsightConnections.Show
        let inspected, reference: Capture?
        let anchor: FlowRecord?
        let axis: IndexAxis
        let sort: Order
    }

    // A discovery opens a bounded sample without replacing a paused list,
    // search, comparison or position in the live workspace.
    private struct Visit {
        let trail: [Location]
        let paused: ConnectionTimeline.Frame?
        let period: Period
    }
    private var previous: Visit?
    package private(set) var evidenceTitle: String?

    package func showEvidence(_ title: String, frame: ConnectionTimeline.Frame) {
        leaveEvidence()
        previous = Visit(trail: trail + [location], paused: paused, period: period)
        clear()
        resetTime(.fifteen)
        axis = .site
        sort = .recent
        paused = frame
        evidenceTitle = title
    }

    package func leaveEvidence() {
        guard let previous else { return }
        self.previous = nil
        evidenceTitle = nil
        paused = previous.paused
        period = previous.period
        trail = previous.trail
        returnToList()
    }

    package var canReturn: Bool { !trail.isEmpty }

    private var location: Location {
        Location(filters: filters, search: search, status: status, inspected: inspected,
                 reference: reference, anchor: anchor, axis: axis, sort: sort)
    }

    private func remember() {
        trail.append(location)
        if trail.count > 20 { trail.removeFirst() }
        anchor = nil
    }

    package func forgetSteps() { trail.removeAll() }

    package func returnToList() {
        guard let previous = trail.popLast() else { return }
        filters = previous.filters
        search = previous.search
        status = previous.status
        inspected = previous.inspected
        reference = previous.reference
        axis = previous.axis
        sort = previous.sort
        anchor = previous.anchor
    }

    package func resetTime(_ value: Period) {
        period = value
        trail.removeAll()
        anchor = nil
    }
    package var search = "" { didSet { if oldValue != search { anchor = nil } } }
    package var status = InsightConnections.Show.all
    package var period = Period.five
    package var paused: ConnectionTimeline.Frame?
    /// What decides the rows and their order: another list starts from its top.
    package struct Narrowing: Hashable {
        let filters: [LinkKey]
        let search: String
        let status: InsightConnections.Show
        let period: Period
        let sort: Order
    }
    package var narrowing: Narrowing {
        Narrowing(filters: filters.map(\.id), search: search, status: status, period: period, sort: sort)
    }
    package var restricted: Bool { !search.isEmpty || status != .all || !filters.isEmpty }
    package var current: Watch { Watch(points: filters) }
    package var primary: Capture? { reference ?? inspected }

    package init(preferences: UserDefaults? = nil) {
        self.preferences = preferences
        if let data = preferences?.data(forKey: Self.storageKey),
           let saved = try? JSONDecoder().decode([Watch].self, from: data) {
            watches = saved.filter { !$0.points.isEmpty }
        }
    }

    package func watches(_ points: [LinkPoint]) -> Bool {
        let keys = Set(points.map(\.id))
        return watches.contains { Set($0.id) == keys }
    }

    package func toggleWatch(_ points: [LinkPoint]) {
        guard !points.isEmpty else { return }
        let keys = Set(points.map(\.id))
        if let index = watches.firstIndex(where: { Set($0.id) == keys }) {
            watches.remove(at: index)
        } else {
            watches.append(Watch(points: points.sorted { $0.id.axis.rawValue < $1.id.axis.rawValue }))
        }
        if let data = try? JSONEncoder().encode(watches) {
            preferences?.set(data, forKey: Self.storageKey)
        }
    }

    package func toggle(_ point: LinkPoint) {
        remember()
        dismissed = nil
        inspected = nil
        if filters.contains(where: { $0.id == point.id }) {
            filters.removeAll { $0.id == point.id }
        } else {
            filters.removeAll { $0.id.axis == point.id.axis && point.id.axis != .group }
            filters.append(point)
        }
    }

    package func selectStatus(_ value: InsightConnections.Show) {
        guard status != value else { return }
        remember()
        status = value
        if value != .all && inspected?.trace.status != value { inspected = nil }
    }

    package func follow(_ points: [LinkPoint]) {
        remember()
        dismissed = nil
        resetFilters()
        closeInspector()
        filters = points
    }

    /// The object the list was narrowed to last, for the details below it.
    package var subject: LinkPoint? {
        filters.last { [.source, .site, .exit].contains($0.id.axis) && $0.id != .blocked && $0.id != dismissed }
    }
    /// The one whose details were closed; choosing it again brings them back.
    package private(set) var dismissed: LinkKey?

    package func dismissSubject() { dismissed = subject?.id }

    /// Takes the choice on one axis back.
    package func clear(_ axis: LinkKey.Axis) {
        guard filters.contains(where: { $0.id.axis == axis }) else { return }
        remember()
        inspected = nil
        filters.removeAll { $0.id.axis == axis }
    }

    package func narrow(to point: LinkPoint) {
        follow([point])
    }

    /// The destination a search names, when it can be one: something to test.
    package static func host(in search: String) -> String? {
        let text = search.trimmingCharacters(in: .whitespaces).lowercased()
        let name = text.contains("://") ? URL(string: text)?.host() ?? "" : text.split(separator: "/").first.map(String.init) ?? ""
        let labels = name.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2, labels.allSatisfy({ !$0.isEmpty && $0.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" } }) else { return nil }
        return name
    }

    package func clear() {
        closeInspector()
        trail.removeAll()
        anchor = nil
        resetFilters()
    }

    package func resetFilters() {
        filters = []
        status = .all
        search = ""
    }

    package func inspect(_ trace: LinkTrace, at: UInt64) {
        if reference?.id == trace.id && reference?.trace.row == trace.row {
            inspected = nil
        } else {
            inspected = Capture(trace: trace, at: at)
        }
    }

    /// Only the explicitly inspected live record follows ticks. Never update
    /// the comparison baseline or infer a retry from a reused numeric id.
    package func refresh(_ row: FlowRow, model: FlowGroupsModel, at: UInt64) {
        guard paused == nil, let current = inspected, current.trace.row.kind == .active,
              current.id == row.record, row != current.trace.row else { return }
        inspected = Capture(trace: model.trace(row), at: at)
    }

    package func toggleScene(_ scene: Capture) {
        if let index = scenes.firstIndex(where: { $0.id == scene.id }) {
            scenes.remove(at: index)
            if reference?.id == scene.id {
                if inspected == nil { inspected = reference }
                reference = nil
            }
        } else {
            scenes.insert(scene, at: 0)
            if inspected?.id == scene.id { inspected = nil }
            reference = scene
        }
    }

    package func recall(_ scene: Capture) {
        narrow(to: scene.trace.host)
        reference = scene
    }

    package func compare(to other: LinkTrace, at: UInt64) {
        guard let primary, primary.id != other.id else { return }
        reference = primary
        inspected = Capture(trace: other, at: at)
    }

    package func closeInspector() {
        reference = nil
        inspected = nil
    }

    package func finishComparison() {
        if inspected == nil { inspected = reference }
        reference = nil
    }

    package func back() {
        if inspected != nil { inspected = nil }
        else if reference != nil { reference = nil }
        else if canReturn { returnToList() }
        else if !search.isEmpty { search = "" }
        else if !filters.isEmpty { filters.removeLast() }
        else if status != .all { status = .all }
        else if evidenceTitle == nil { paused = nil }
    }

    /// The page went away; what it was narrowed to, has open and was read at stays for the next visit.
    package func suspend() { paused = nil }

    package func endVisit() {
        leaveEvidence()
        paused = nil
        clear()
    }
}

/// The sidebar, status totals and connection list derive from these same
/// individual records. Pin badges ignore temporary search and status filters.
package struct LinkPool {
    package struct Group: Identifiable, Equatable {
        package let point: LinkPoint
        package let origin: FlowOrigin?
        package var id: LinkKey { point.id }
        package var count = 0
        /// Its hosts in trouble.
        package fileprivate(set) var troubled: [HostReach.Trouble] = []
        /// What it is caught in, or a connection of it failed in: while it has any that failed,
        /// it is marked exactly when one of them is red.
        package fileprivate(set) var trouble: Trouble?
        package var bytes: UInt64 = 0
        package var rate: UInt64 = 0

        package init(_ point: LinkPoint, origin: FlowOrigin? = nil) {
            self.point = point
            self.origin = origin
        }
    }

    package let visible: [LinkTrace]
    package let groups: [Group]
    package let totals: [InsightConnections.Show: Int]
    /// Whether one of those that failed did so in a listed problem.
    package let troubled: Bool
    /// What the active connections move now, whichever status is shown.
    package let moving: Traffic
    package typealias Traffic = LinkInvestigation.Traffic
    package let counts: [[LinkKey]: Int]
    package let reply: LinkTrace?

    /// Closest first byte observed on the same known network and destination.
    /// A response says nothing about application-level success or causality.
    package static func comparable(_ candidate: FlowRow, to original: FlowRow) -> Bool {
        original.networkId != nil && candidate.networkId == original.networkId &&
            original.network == candidate.network && original.port == candidate.port &&
            !original.host.isEmpty && original.host.caseInsensitiveCompare(candidate.host) == .orderedSame &&
            candidate.record != original.record && candidate.timing?.firstDownloadMs != nil &&
            candidate.kind != .rejected && !InsightConnections.failed(candidate)
    }

    @MainActor package init(frame: ConnectionTimeline.Frame, model: FlowGroupsModel, state: LinkInvestigation) {
        let range = state.period.bounds(frame.end)
        let axis = state.axis, rank = state.rank
        let focus = state.current.id
        let others = focus.filter { $0.axis != axis.axis }
        // Apply the same configuration generation and indexes to the entire interval.
        let naming = model.naming, troubles = model.troubles()
        var troubled = false
        var groups: [LinkKey: Group] = [:]
        var reach: [LinkKey: HostReach] = [:]
        let search = state.search.trimmingCharacters(in: .whitespacesAndNewlines)
        let watches = state.watches.map(\.id)
        var results: [LinkTrace] = []
        if search.isEmpty && focus.isEmpty && state.status == .all {
            results.reserveCapacity(frame.rows.count)
        }
        var totals: [InsightConnections.Show: Int] = [:]
        var counts: [[LinkKey]: Int] = [:]
        var down: UInt64 = 0, up: UInt64 = 0
        let status = state.status
        let original = state.primary?.trace.row
        var closest: (trace: LinkTrace, distance: UInt64)?
        let sample = state.evidenceTitle != nil
        for row in frame.rows where sample || ConnectionTimeline.overlaps(row, range) {
            let item = LinkTrace(row, naming.names(row)).judged(by: troubles)
            let own = !sample && row.isAside(from: focus)
            let inIndex = (!own || axis == .source) && others.allSatisfy(item.contains) && item.matches(search)
            let matches = inIndex && (focus.count == others.count || focus.allSatisfy(item.contains))
            if let original, Self.comparable(row, to: original) {
                let distance = max(row.startedMs, original.startedMs) - min(row.startedMs, original.startedMs)
                if distance < (closest?.distance ?? .max) { closest = (item, distance) }
            }
            for keys in watches where keys.allSatisfy(item.contains) && (!own || keys.contains(item.source.id)) { counts[keys, default: 0] += 1 }
            if inIndex && (status == .all || status == item.status) {
                let point: LinkPoint = switch axis {
                case .source: item.source
                case .site: item.site
                case .host: item.host
                case .exit: item.exit
                }
                var group = groups[point.id] ?? Group(point, origin: axis == .source ? row.origin : nil)
                group.count += 1
                group.trouble = Troubles.worse(group.trouble, item.trouble)
                reach[point.id, default: HostReach()].add(row, direct: item.direct)
                // Only what orders them is counted, or they would change every second.
                if rank == .bytes { group.bytes &+= row.downloaded &+ row.uploaded }
                if rank == .rate { group.rate &+= row.downRate &+ row.upRate }
                groups[point.id] = group
            }
            guard matches && !own else { continue }
            totals[.all, default: 0] += 1
            if item.status != .all { totals[item.status, default: 0] += 1 }
            if item.trouble != nil { troubled = true }
            if item.status == .active {
                down &+= row.downRate
                up &+= row.upRate
            }
            if status == .all || item.status == status { results.append(item) }
        }
        for (key, reach) in reach {
            groups[key]?.troubled = reach.troubled
            if let trouble = troubles[key] { groups[key]?.trouble = trouble }
        }
        self.groups = groups.values.sorted {
            let own = $0.origin?.kind == .rivulet
            if own != ($1.origin?.kind == .rivulet) { return !own }
            switch rank {
            case .count where $0.count != $1.count: return $0.count > $1.count
            case .bytes where $0.bytes != $1.bytes: return $0.bytes > $1.bytes
            case .rate where $0.rate != $1.rate: return $0.rate > $1.rate
            default: return $0.point.title.localizedStandardCompare($1.point.title) == .orderedAscending
            }
        }
        let order = state.sort
        func latency(_ row: FlowRow) -> Double {
            row.timing?.firstDownloadMs ?? -1
        }
        func bytes(_ row: FlowRow) -> Int64 { row.kind == .rejected ? -1 : Int64(clamping: row.downloaded &+ row.uploaded) }
        moving = Traffic(down: down, up: up)
        if order.live {
            let still = state.paused != nil
            visible = state.standing.ordered(results, by: { model.speed($0.row, order, still: still) }, for: state.narrowing)
        } else { visible = results.sorted {
            let a = $0.row, b = $1.row
            switch order {
            case .ended where a.endedMs != b.endedMs: return (a.endedMs ?? 0) > (b.endedMs ?? 0)
            case .bytes where bytes(a) != bytes(b): return bytes(a) > bytes(b)
            case .latency where latency(a) != latency(b): return latency(a) > latency(b)
            default: break
            }
            if $0.row.startedMs != $1.row.startedMs { return $0.row.startedMs > $1.row.startedMs }
            return $0.row.id > $1.row.id
        } }
        self.totals = totals
        self.troubled = troubled
        self.counts = counts
        reply = closest?.trace
    }
}

/// One list's connections, as they are now or as they were when it was paused.
package struct LinkListing {
    package let model: FlowGroupsModel
    package let frame: ConnectionTimeline.Frame
    package let pool: LinkPool
    /// Whether it was narrowed, and how many the same conditions find over every network where its
    /// own has none.
    package let restricted: Bool
    package let elsewhere: Int

    @MainActor package init(_ model: FlowGroupsModel, _ state: LinkInvestigation) {
        self.model = model
        restricted = state.restricted
        if let paused = state.paused {
            frame = paused
        } else {
            let end = InsightInterval.ms(Date()) + 1
            frame = ConnectionTimeline.Frame(end: end, network: model.network, rows: model.rows,
                incomplete: model.flows.lacks(since: state.period.bounds(end).lowerBound))
        }
        pool = LinkPool(frame: frame, model: model, state: state)
        elsewhere = !pool.visible.isEmpty || state.paused != nil || model.network == nil ? 0
            : LinkPool(frame: .init(end: frame.end, network: nil, rows: model.flows.rows,
                                    incomplete: frame.incomplete), model: model, state: state).visible.count
    }
}

extension FlowGroupsModel {
    /// What a row moves by, for the order: evened out over a few seconds, but in a list that
    /// was paused exactly what it shows.
    func speed(_ row: FlowRow, _ order: LinkInvestigation.Order, still: Bool = false) -> UInt64 {
        (still ? nil : flows.speed(row.record, order)) ?? (order == .upRate ? row.upRate : row.downRate)
    }

    package func trace(_ row: FlowRow) -> LinkTrace {
        LinkTrace(row, naming.names(row)).judged(by: troubles())
    }
}
