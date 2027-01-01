import Foundation
import Observation
import RivuletControl

/// The connections page's data. Exists only while the page is on screen; it subscribes to
/// the flow events then and drops everything when the page goes.
@MainActor @Observable
public final class ConnectionsModel {
    public var search = ""

    /// Filter by the actual outbound of each flow.
    public var route = RouteFilter.all
    /// Connections to the same place as one row (`FlowMerge`).
    public var merge = false
    public var selection: Set<FlowRecord> = [] {
        didSet { selectionChanged() }
    }
    /// One object per row, which a second of traffic changes in place.
    public private(set) var live: [LiveFlow] = []
    /// Counts the changes to the values of rows already in `live`: thousands of rows are
    /// watched as one.
    private var revision = 0
    public private(set) var total: UInt64 = 0
    /// Whether the list has been read once: before that an empty list says nothing.
    public private(set) var loaded = false
    /// The rows are those of the last visit, until the list is read again.
    public private(set) var rereading = false
    public private(set) var explanation: Explanation?
    /// The connection `explanation` is about.
    public private(set) var explained: FlowRow?
    public private(set) var explaining = false
    public private(set) var explainError: String?
    /// Set to show the "更改走向" sheet for a row.
    public var reroute: RerouteDraft?
    /// The filter menu's choices besides `route`.
    public var filter = ConnectionList.Filter()

    @ObservationIgnored public let store: KernelStore
    /// The configuration's route rules, for naming and explaining them.
    @ObservationIgnored public private(set) var rules: [JSONValue] = []
    private var rulesGeneration: UInt64?
    private var pastRules: [UInt64: [JSONValue]] = [:]
    @ObservationIgnored private var readingRules: Set<UInt64> = []
    /// `route.final`, the default for "代理".
    @ObservationIgnored private(set) var final: String?
    /// Whether a rule can go into the configuration in use.
    public private(set) var canWrite = false
    @ObservationIgnored private var explainSeq = 0
    @ObservationIgnored private var rulesSeq = 0
    @ObservationIgnored private var snapshotSeq = 0
    @ObservationIgnored private var readingSnapshot = false

    /// Ended and refused connections kept on screen.
    static let keep = 500
    static let pageKinds: Set<EventKind> = [.flowOpened, .flowClosed, .flowRejected, .traffic]

    public init(store: KernelStore) {
        self.store = store
    }

    func attach() {
        store.setPageKinds("connections", Self.pageKinds)
        let seq = snapshotSeq
        Task {
            await loadRules()
            if seq == snapshotSeq && (!loaded || rereading || unavailable != nil) && !readingSnapshot { await load() }
        }
    }

    func detach() {
        disconnected()
        store.setPageKinds("connections", [])
    }

    /// A phone's page goes: it shows the same again at once when it is back, and reads anew.
    func suspend() {
        guard loaded else { return detach() }
        stopReading()
        rereading = true
        store.setPageKinds("connections", [])
    }

    /// The rows as they are now.
    public var rows: [FlowRow] {
        _ = revision
        return live.map(\.row)
    }

    /// A row as it is now.
    func row(_ id: FlowRecord) -> FlowRow? {
        _ = revision
        return live.first { $0.id == id.id && $0.record == id }?.row
    }

    /// The rows the search and the filters leave.
    public var visible: [LiveFlow] {
        if search.isEmpty && route == .all && filter.isEmpty { return live }
        let roles = route == .all ? nil : store.flowRoles
        let generation = store.flowGeneration
        let filter = filter
        return live.filter {
            $0.row.matches(search) && route.admits($0.row, role: $0.row.generation == generation ? roles?[$0.row.outbound] : nil) && filter.admits($0.row)
        }
    }

    /// Whether anything narrows the table.
    public var narrowed: Bool { !search.isEmpty || route != .all || !filter.isEmpty }

    /// A displayed row carries the exact IDs it represents, including after a refresh.
    public func display() -> [FlowRow] {
        let rows = visible.map(\.row)
        return merge ? FlowMerge.merge(rows) : rows
    }

    public var selectedRows: [FlowRow] {
        guard !selection.isEmpty else { return [] }
        let shown = display().filter { selection.contains($0.record) }
        // A newer row can become the representative when a selected
        // attempt ends. Keep its own evidence, never the new row's actions.
        if shown.isEmpty, merge, selection.count == 1,
           let selected = visible.first(where: { $0.record == selection.first }) {
            return [selected.row]
        }
        // A connection can end while its details are open under the active-only filter.
        // Only retain an actual ended row, never a stale active row with close actions.
        guard shown.isEmpty, selection.count == 1, filter.onlyActive,
              let row = live.first(where: { $0.record == selection.first })?.row, row.kind == .ended else { return shown }
        return [row]
    }

    @ObservationIgnored private var session = 0

    private func stopReading() {
        reroute = nil
        lastFailures = []
        pendingRefusals = false
        refreshFailure = nil
        lastCheck = 0
        rulesSeq += 1
        snapshotSeq += 1
        readingSnapshot = false
        pendingRows = [:]
        queuedActive = [:]
        pendingEnds = [:]
    }

    func disconnected() {
        stopReading()
        session += 1
        rulesGeneration = nil
        pastRules = [:]
        readingRules = []
        live = []
        loaded = false
        rereading = false
        readFailure = nil
        omissions = [:]
        total = 0
        scores = [:]
        selection = []
    }

    /// The one list (`ConnectionList`): the active connections, and the ended and refused
    /// ones of the last 15 minutes (from the state directory when memory no longer has
    /// them), the busiest first.
    func load() async {
        snapshotSeq += 1
        let seq = snapshotSeq
        readingSnapshot = true
        defer {
            if seq == snapshotSeq {
                readingSnapshot = false
                flush()
            }
        }
        let c = store.connection
        let now = Self.nowMs()
        let activePage = FlowPage(limit: 5000, scope: .active)
        let closedPage = FlowPage(limit: UInt32(ConnectionList.keepFinished), scope: .closed, sinceMs: now - ConnectionList.windowMs)
        let rejectedPage = FlowPage(limit: UInt32(Self.keep), scope: .rejected)
        async let a = try? c.flows(activePage)
        async let b = try? c.flows(closedPage)
        async let r = try? c.flows(rejectedPage)
        let (active, closed, rejected) = await (a, b, r)
        guard seq == snapshotSeq else { return }
        // What could be read shows; what could not is said and read again shortly.
        guard active != nil || closed != nil || rejected != nil else {
            readFailure = L("连接列表暂时读不到")
            rereading = false
            retry(seq)
            return
        }
        let failed = [
            active == nil ? L("活动连接") : nil,
            closed == nil ? L("已结束连接") : nil,
            rejected == nil ? L("拦截记录") : nil,
        ].compactMap { $0 }
        readFailure = failed.isEmpty ? nil : L("%@暂时读不到", failed.joined(separator: L("、")))
        if !failed.isEmpty { retry(seq) }
        refreshFailure = nil
        lastCheck = now
        omissions = [:]
        for (page, scope) in [(active, FlowScope.active), (closed, .closed), (rejected, .rejected)] {
            if let page, let missing = Omission(page, scope) { omissions[scope] = missing }
        }
        var rows: [Member: FlowRow] = [:]
        for (page, kind) in [(active, FlowRow.Kind.active), (closed, .ended), (rejected, .rejected)] {
            for flow in page?.flows ?? [] {
                let row = sessionRow(flow)
                guard row.kind == kind else { continue }
                rows[row.record] = row
            }
        }
        // Reconcile before resolving the selection: the two reads can both
        // miss a flow whose close arrived while they were in flight.
        reconcile(snapshot: rows)
        if let active, active.total > active.flows.count {
            total += active.total - UInt64(active.flows.count)
        }
        loaded = true
        rereading = false
    }

    static func nowMs() -> UInt64 { UInt64(Date().timeIntervalSince1970 * 1000) }

    /// Which of the list's reads failed last time, when any did.
    private var readFailure: String?
    /// Records the kernel had but the list did not read, by scope.
    private var omissions: [FlowScope: Omission] = [:]
    private struct Omission {
        let count: UInt64
        /// They ended before this; the lists have the latest first.
        let before: UInt64

        init(count: UInt64, before: UInt64) {
            self.count = count
            self.before = before
        }

        init?(_ page: FlowList, _ scope: FlowScope) {
            guard page.total > page.flows.count else { return nil }
            self.init(count: page.total - UInt64(page.flows.count), before: scope == .active ? .max : page.flows.last?.endedMs ?? .max)
        }
    }
    private var refreshFailure: String?
    /// What could not be read, in words.
    public var unavailable: String? { readFailure ?? refreshFailure }
    /// How many records the kernel had that the list did not read (it reads a bounded page
    /// of each kind, and keeps the latest ended ones); 0 when it read them all.
    public var omitted: UInt64 { omissions.values.reduce(0) { $0 + $1.count } }
    /// Whether some connection open since then is not in the list.
    package func lacks(since: UInt64) -> Bool { unavailable != nil || omissions.values.contains { $0.before > since } }
    static let retryAfter: Duration = .seconds(3)

    /// Reads the list again after a failed read, unless it was read again or left since.
    private func retry(_ seq: Int) {
        Task { [weak self] in
            try? await Task.sleep(for: Self.retryAfter)
            guard let self, seq == snapshotSeq, !readingSnapshot, unavailable != nil else { return }
            await load()
        }
    }

    /// Only details ask for older configurations. The list must not fetch a
    /// configuration for every generation just to name its rows.
    public func ruleTitle(_ row: FlowRow, includingPast: Bool = false) -> String {
        guard row.session == session, let n = unnamedRule(row.reason), n > 0 else { return row.rule }
        if row.kind == .rejected, let name = row.rejectedRule, name != ruleFromSummary(row.reason) { return name }
        let list: [JSONValue]
        if row.generation == rulesGeneration { list = rules }
        else if includingPast { list = rulesForGeneration(row.generation) }
        else { return row.rule }
        guard list.indices.contains(n - 1) else { return L("规则 %@", n) }
        return RuleText.title(list[n - 1], index: n - 1)
    }

    /// A missing generation stays unknown. Even an answer to a numbered request
    /// must bear that number, and numbers start over with another kernel.
    private func rulesForGeneration(_ generation: UInt64) -> [JSONValue] {
        if let known = pastRules[generation] { return known }
        guard readingRules.insert(generation).inserted else { return [] }
        Task { [weak self, session, connection = store.connection] in
            let view = try? await connection.call(Methods.configGet, generation: generation)
            guard let self, self.session == session else { return }
            readingRules.remove(generation)
            if pastRules.count >= 16 { pastRules.removeAll() }
            pastRules[generation] = if let view, view.generation == generation { Profile.rules(view.config) } else { [] }
        }
        return []
    }

    func loadRules() async {
        rulesSeq += 1
        let request = rulesSeq
        invalidateExplanation()
        rulesGeneration = nil
        rules = []
        if let v = try? await store.connection.call(Methods.configGet), request == rulesSeq {
            rules = Profile.rules(v.config)
            rulesGeneration = v.generation
            final = Profile.final(v.config)
            canWrite = v.file.fromFile && ChangeBase(v).rulesKnown
        }
        if request == rulesSeq { selectionChanged() }
    }

    @ObservationIgnored private var lastFailures: [InsightActivity] = []
    @ObservationIgnored private var lastCheck: UInt64 = 0
    @ObservationIgnored private var checkingClosed = false
    @ObservationIgnored private var pendingRefusals = false

    /// A refusal notice lacks the admission network, timestamp and route.
    /// Replace provisional rows with the bounded kernel sample on the next tick.
    private func refreshRefusals(_ seq: Int) async {
        let provisional = live.filter { $0.row.kind == .rejected && $0.row.provisional }
        guard !provisional.isEmpty else {
            pendingRefusals = pendingRows.values.contains(where: \.provisional)
            return
        }
        pendingRefusals = false
        let page = FlowPage(limit: UInt32(Self.keep), scope: .rejected)
        let result = try? await store.connection.flows(page)
        guard seq == snapshotSeq, !Task.isCancelled else { return }
        guard let result else {
            pendingRefusals = true
            refreshFailure = L("拦截记录的网络和时间暂时无法核对")
            return
        }
        refreshFailure = nil
        let obsolete = Set(provisional.map(\.record))
        live.removeAll { obsolete.contains($0.record) }
        if !selection.isDisjoint(with: obsolete) { selection.subtract(obsolete) }
        for flow in result.flows where flow.state == .rejected {
            let row = sessionRow(flow)
            pendingRows[row.record] = row
        }
        if let missing = Omission(result, .rejected) { omissions[.rejected] = missing }
        flush()
    }

    /// A failed dial emits neither an open nor a close. Reuse the report tick,
    /// reading only recent endings on new evidence, or a small in-memory page
    /// occasionally for unlabelled traffic and older kernels.
    func refreshEndings(_ report: InsightServices?, now: UInt64 = ConnectionsModel.nowMs()) async {
        guard loaded, !readingSnapshot, !checkingClosed else { return }
        checkingClosed = true
        defer { checkingClosed = false }
        let seq = snapshotSeq
        let context = HomeLayers.Context(store.info)
        if pendingRefusals {
            await refreshRefusals(seq)
            guard seq == snapshotSeq, context == HomeLayers.Context(store.info) else { return }
        }
        let failures = report?.activity?.filter { $0.state == "failed" } ?? []
        let changed = !failures.isEmpty && failures != lastFailures
        let waiting = live.contains { $0.row.state == .connecting }
        guard changed || waiting || now < lastCheck || now - lastCheck >= 15_000 else {
            lastFailures = failures
            return
        }
        let since = now > ConnectionList.windowMs ? now - ConnectionList.windowMs : 0
        let page = FlowPage(limit: 256, scope: .closed,
                            sinceMs: changed || waiting ? max(since, lastCheck > 2000 ? lastCheck - 2000 : 0) : nil)
        let recent = try? await store.connection.flows(page)
        guard seq == snapshotSeq, !Task.isCancelled,
              context == HomeLayers.Context(store.info) else { return }
        guard let result = recent else {
            refreshFailure = L("最近的结束记录暂时无法核对")
            return
        }
        if !pendingRefusals { refreshFailure = nil }
        if let missing = Omission(result, .closed), missing.before > lastCheck { omissions[.closed] = missing }
        lastCheck = now
        lastFailures = failures
        let current = Dictionary(uniqueKeysWithValues: live.map { ($0.record, $0) })
        for flow in result.flows {
            let row = sessionRow(flow)
            guard row.kind == .ended, let end = row.endedMs, end >= since else { continue }
            if let old = pendingRows[row.record] ?? current[row.record]?.row {
                guard old.kind == .active && Member(old).matches(row) else { continue }
            }
            pendingRows[row.record] = row
        }
        flush()
    }

    // MARK: Events

    // Connections opening and closing are applied to the table at most once a second:
    // every change to the row list makes the table lay out all its rows again, and a
    // browser opens and closes many connections a second.
    private typealias Member = FlowRecord
    @ObservationIgnored private var pendingRows: [Member: FlowRow] = [:]
    @ObservationIgnored private var queuedActive: [UInt64: Member] = [:]
    /// A close without a queued opening needs the previous row or the snapshot.
    @ObservationIgnored private var pendingEnds: [UInt64: FlowEnd] = [:]
    /// Each active connection's rate, smoothed over a few seconds, which orders them.
    @ObservationIgnored private var scores: [Member: Speed] = [:]

    /// A connection's rate over its last few seconds.
    private struct Speed {
        var down, up: Double
        var total: Double { down + up }
    }

    /// What an active connection moves, evened out over its last few seconds.
    package func speed(_ record: FlowRecord, _ order: LinkInvestigation.Order) -> UInt64? {
        scores[record].map { UInt64((order == .upRate ? $0.up : $0.down).rounded()) }
    }

    @ObservationIgnored private var samplesSinceOrder = 0
    /// Seconds of traffic between reorderings, so rows do not jump under the pointer.
    static let reorderEvery = 3
    @ObservationIgnored private var flushScheduled = false
    static let batchInterval: Duration = .seconds(1)

    private func sessionRow(_ f: Flow) -> FlowRow {
        var row = FlowRow(flow: f)
        row.session = session
        return row
    }

    func opened(_ f: Flow) {
        let row = sessionRow(f)
        if let old = pendingRows[row.record], old.kind == .ended { return }
        queuedActive[f.id] = row.record
        pendingRows[row.record] = row
        scheduleFlush()
    }

    private func matches(_ end: FlowEnd, _ row: FlowRow) -> Bool {
        row.kind == .active && (row.outbound == end.route.outbound || row.network == .udp)
            && (end.networkId == nil || row.networkId == end.networkId)
    }

    func closed(_ end: FlowEnd) {
        if let key = queuedActive[end.id], let row = pendingRows[key] {
            guard matches(end, row) else { return }
            queuedActive[end.id] = nil
            pendingRows[key] = end.onlyRefused == true ? nil : row.ended(end, at: Self.nowMs())
        } else {
            pendingEnds[end.id] = end
        }
        scheduleFlush()
    }

    func rejected(_ r: FlowRejection, generation: UInt64 = 0) {
        pendingRefusals = true
        var row = FlowRow(rejection: r, at: Self.nowMs())
        row.session = session
        row.generation = generation
        pendingRows[row.record] = row
        scheduleFlush()
    }

    private func scheduleFlush() {
        guard !flushScheduled else { return }
        flushScheduled = true
        Task {
            try? await Task.sleep(for: Self.batchInterval)
            flushScheduled = false
            flush()
        }
    }

    /// Applies the batched changes in one step: new connections in, ended ones turned
    /// faded, refused ones added, the ones past 15 minutes out.
    func flush() {
        guard !readingSnapshot, !pendingRows.isEmpty || !pendingEnds.isEmpty else { return }
        reconcile()
        let opened = live.filter { $0.row.kind == .active && $0.row.outbound.isEmpty && $0.routeReads == 0 }
        if !opened.isEmpty { readRoutes(of: opened) }
    }

    /// A snapshot replaces the list. Only events and evidence of a matching
    /// close may override it. Keep the existing live objects on ordinary ticks.
    private func reconcile(snapshot: [Member: FlowRow]? = nil) {
        let now = Self.nowMs()
        let previous = Dictionary(uniqueKeysWithValues: live.map { ($0.record, $0) })
        var next = snapshot?.mapValues(LiveFlow.init) ?? previous
        if snapshot != nil {
            for (id, flow) in previous where flow.row.kind == .ended {
                if let row = next[id]?.row, row.kind == .active, Member(row).matches(flow.row) {
                    next[id] = flow
                }
            }
        }
        // FlowEnd lacks a start time. Bind it to the row known when the
        // event arrived before considering a snapshot with a recycled ID.
        if !pendingEnds.isEmpty {
            var openings: [UInt64: FlowRow] = [:]
            for flow in next.values where flow.row.kind == .active { openings[flow.id] = flow.row }
            for flow in previous.values where flow.row.kind == .active { openings[flow.id] = flow.row }
            for (id, end) in pendingEnds {
                guard let row = openings[id], matches(end, row),
                      next[row.record]?.row.kind != .ended, queuedActive[id] != row.record else { continue }
                next[row.record] = end.onlyRefused == true ? nil : LiveFlow(row.ended(end, at: now))
            }
        }
        for (key, row) in pendingRows {
            if let other = next[key]?.row {
                guard other.kind == .active, row.kind == .ended ||
                    (other.state == .connecting && row.state == .established) else { continue }
            }
            if row.kind == .active, previous[key]?.row.kind == .ended { continue }
            next[key] = LiveFlow(row)
        }
        pendingRows = [:]
        queuedActive = [:]
        pendingEnds = [:]
        let since = now - ConnectionList.windowMs
        next = next.filter { _, flow in
            flow.row.kind == .active || (flow.row.endedMs ?? flow.row.startedMs) >= since
        }
        if snapshot != nil {
            scores = next.mapValues { Speed(down: Double($0.row.downRate), up: Double($0.row.upRate)) }
        } else {
            scores = scores.filter { next[$0.key]?.row.kind == .active }
        }
        live = reordered(next, limitFinished: snapshot == nil)
        total = UInt64(live.lazy.filter { $0.row.kind == .active }.count)
        guard !selection.isEmpty else { return }
        let retained = Set(live.compactMap { flow -> Member? in
            guard selection.contains(flow.record), let old = previous[flow.record]?.row,
                  old.kind == flow.row.kind || (old.kind == .active && flow.row.kind == .ended) else { return nil }
            return flow.record
        })
        if retained != selection || retained.contains(where: { previous[$0] !== next[$0] }) {
            selection = retained
        }
    }

    /// The snapshot already has per-scope limits. Bound the combined history on live updates.
    private func reordered(_ byID: [Member: LiveFlow], limitFinished: Bool = true) -> [LiveFlow] {
        let scores = scores
        let ordered = ConnectionList.order(byID.values.map(\.row), score: { scores[$0.record]?.total ?? 0 })
        let count = limitFinished ? ordered.prefix { $0.kind == .active }.count + ConnectionList.keepFinished : ordered.count
        if ordered.count > count, let last = ordered[..<count].last {
            omissions[.closed] = Omission(count: max(omissions[.closed]?.count ?? 0, UInt64(ordered.count - count)), before: last.endedMs ?? .max)
        }
        return ordered.prefix(count).compactMap { byID[$0.record] }
    }

    /// Per-flow traffic of one second. Flows absent from the sample moved nothing.
    func traffic(_ flows: [FlowTraffic]) {
        // What opened and closed since goes with it: one change a second, not two.
        if flushScheduled { flush() }
        guard !live.isEmpty else { return }
        let moved = Dictionary(flows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var unrouted: [LiveFlow] = []
        for flow in live where flow.row.kind == .active {
            var row = flow.row
            if let t = moved[row.id] {
                row.apply(t)
                if row.outbound.isEmpty, flow.routeReads < 3 { unrouted.append(flow) }
            } else {
                row.downRate = 0
                row.upRate = 0
            }
            if row != flow.row { flow.row = row }
            let now = Speed(down: Double(row.downRate), up: Double(row.upRate))
            let last = scores[row.record] ?? now
            scores[row.record] = Speed(down: Self.smoothing * now.down + (1 - Self.smoothing) * last.down,
                                       up: Self.smoothing * now.up + (1 - Self.smoothing) * last.up)
        }
        revision &+= 1
        if !unrouted.isEmpty { readRoutes(of: unrouted) }
        samplesSinceOrder += 1
        if samplesSinceOrder >= Self.reorderEvery {
            samplesSinceOrder = 0
            let next = reordered(Dictionary(uniqueKeysWithValues: live.map { ($0.record, $0) }))
            if next.map(\.record) != live.map(\.record) { live = next }
        }
    }

    /// A datagram session is announced before the kernel chose its way out, which it does
    /// with the first datagram. Nothing announces the choice, so it is read.
    private func readRoutes(of flows: [LiveFlow]) {
        for flow in flows { flow.routeReads += 1 }
        let seq = snapshotSeq
        Task {
            let page = FlowPage(filter: FlowFilter(network: .udp), limit: 5000, scope: .active)
            guard let list = try? await store.connection.flows(page), seq == snapshotSeq else { return }
            let routes = Dictionary(list.flows.map { (Member($0), $0.route) }, uniquingKeysWith: { a, _ in a })
            for flow in flows where flow.row.outbound.isEmpty {
                if let route = routes[flow.row.record], !route.outbound.isEmpty { flow.row.take(route) }
            }
            revision &+= 1
        }
    }

    /// How much a second of traffic moves an active connection's place.
    static let smoothing = 0.5

    // MARK: Selection and explanation

    func invalidateExplanation() {
        explainSeq += 1
        explanation = nil
        explained = nil
        explainError = nil
        explaining = false
    }

    private func selectionChanged() {
        let single = selection.count == 1 ? live.first { $0.record == selection.first }?.row : nil
        store.focusedFlow = single
        invalidateExplanation()
        guard let single else { return }
        let request = explainSeq
        Task {
            guard request == explainSeq else { return }
            await explain(single)
        }
        if single.kind == .active { Task { await loadTiming(single) } }
    }

    /// Traffic ticks omit bulk-transfer evidence. Read it once on selection,
    /// guarding against a close or a reused id while the request was in flight.
    package func loadTiming(_ selected: FlowRow) async {
        let page = FlowPage(filter: FlowFilter(id: selected.id), limit: 1, scope: .active)
        guard let f = try? await store.connection.call(Methods.flowsList, page).flows.first,
            session == selected.session, FlowRecord(f) == selected.record,
            let flow = live.first(where: { $0.record == selected.record }), flow.row.kind == .active,
            flow.row.session == session
        else { return }
        if flow.row.timing == nil { flow.row.timing = f.timing }
        if let detail = f.detail { flow.row.detail = detail }
        if let transfer = f.transfer { flow.row.transfer = transfer }
        revision &+= 1
    }

    func explain(_ row: FlowRow) async {
        explainSeq += 1
        let mine = explainSeq
        explaining = true
        defer { if mine == explainSeq { explaining = false } }
        do {
            let record = try await store.connection.call(Methods.routeExplain, Explain(row))
            guard mine == explainSeq else { return }
            explanation = Explanation(record: record, rules: rules)
            explained = row
        } catch {
            guard mine == explainSeq else { return }
            explainError = KernelStore.message(error)
        }
    }

    // MARK: Actions

    /// Use only the captured members still present in the current filtered result.
    public func close(_ rows: [FlowRow]) {
        guard store.status.isOpen else { return }
        let captured = Set(rows.filter { $0.kind == .active && $0.session == session }.flatMap {
            [Member($0)] + $0.additionalMembers
        })
        let targets = visible.compactMap { flow -> Member? in
            guard flow.row.kind == .active else { return nil }
            let member = Member(flow.row)
            return captured.contains(member) ? member : nil
        }
        guard !targets.isEmpty else { return }
        let connection = store.connection
        let epoch = session
        Task {
            for member in targets {
                guard session == epoch, store.status.isOpen else { return }
                let id = member.id
                // A pending open or a retained sample may outlive its kernel ID.
                let page = FlowPage(filter: FlowFilter(id: id), limit: 2, scope: .active)
                let active = try? await connection.call(Methods.flowsList, page)
                guard session == epoch, store.status.isOpen else { return }
                guard let active, active.flows.count == 1, let flow = active.flows.first, FlowRecord(flow) == member else {
                    store.actionError = L("无法核对原活动连接，已跳过关闭")
                    continue
                }
                guard pendingEnds[id] == nil,
                      queuedActive[id].map({ $0 == member }) != false,
                      let row = live.first(where: { $0.record == member })?.row,
                      row.kind == .active, Member(row) == member else { continue }
                if let change = pendingRows[member],
                   change.kind != .active || Member(change) != member { continue }
                do {
                    _ = try await connection.call(Methods.flowsClose, CloseFlows(selection: .flowId(id)))
                } catch {
                    store.actionError = L("关闭连接失败：%@", KernelStore.message(error))
                }
            }
        }
    }

    /// Starts "更改走向" for a row, preselecting `outbound`.
    public func beginReroute(_ row: FlowRow, to outbound: String? = nil, site: Reroute.Site? = nil) {
        // A finished connection stays what it was, also one older than the list keeps.
        let current = row.kind == .active && row.session != session ? nil
            : live.first { $0.record == row.record }?.row ?? (row.kind == .active ? nil : row)
        guard let current, Member(row).matches(current),
              current.host == row.host, current.registrable == row.registrable,
              row.targetAddress != nil else {
            store.actionError = L("连接已更新，请重新选择目标")
            return
        }
        reroute = RerouteDraft(
            member: Member(row), generation: store.info?.generation, host: row.host, registrable: row.registrable, app: Reroute.App(row),
            site: site, current: row.outbound,
            outbound: outbound ?? store.preferredReroute(from: row.outbound, final: final),
            scope: site == nil ? .exact : .registrable)
        // The rule goes in front of the one routing this connection, known once it is explained.
        if selection != [row.record] { selection = [row.record] }
        if explained.map(Member.init) != Member(row) || explanation?.destination.isEmpty != false {
            Task {
                await explain(row)
                if reroute?.member == Member(row), explained.map(Member.init) == Member(row) {
                    reroute?.position = explanation?.position ?? .before(0)
                }
            }
        } else {
            reroute?.position = explanation?.position ?? .before(0)
        }
    }

    /// Starts "更改走向" for a site as a whole, from the last connection to it that is known.
    package func beginReroute(site: SiteKey, domains: [String] = []) {
        let rows = rows.filter { $0.kind != .rejected && $0.targetAddress != nil && $0.belongs(to: .site(site.key)) }
        guard let last = rows.max(by: { $0.startedMs < $1.startedMs }) else {
            store.actionError = L("最近没有到 %@ 的连接", site.name ?? site.key)
            return
        }
        // A menu knows the site by its connections alone.
        var seen: [String] = domains
        for row in rows where domains.isEmpty {
            let domain = row.registrable ?? row.host
            if !seen.contains(domain) { seen.append(domain) }
        }
        beginReroute(last, site: Reroute.Site(site, domains: seen))
    }

    /// Where the new rule goes, in words.
    public func placement(_ draft: RerouteDraft) -> String {
        switch draft.position {
        case .end: return L("末尾（默认之前）")
        case .before(let i):
            guard i > 0 else { return L("最前") }
            let name = rules.indices.contains(i) ? Explanation.ruleName(i, nil, rules[i]) : L("规则 %@", i + 1)
            return L("「%@」之前", name)
        }
    }

    /// The rule is for where the connection went; whether that one is open still does not matter.
    public func commitReroute(_ draft: RerouteDraft) {
        reroute = nil
        guard draft.generation == store.info?.generation else {
            store.actionError = L("配置已更新，请重新更改走向")
            return
        }
        Task { await store.add(draft, rules: rules) }
    }
}

/// The choices of a "更改走向" sheet.
public struct RerouteDraft: Identifiable, Equatable, Sendable {
    public enum Duration: String, CaseIterable, Sendable {
        case halfHour, hour, day
        /// Not for a while: the rule goes into the configuration.
        case always

        /// What a change that ends by itself can last.
        public static let temporary: [Duration] = [.halfHour, .hour, .day]

        public var label: String {
            switch self {
            case .halfHour: L("30 分钟")
            case .hour: L("1 小时")
            case .day: L("1 天")
            case .always: TextTable.text(.message, "reroute_always")
            }
        }

        var milliseconds: UInt64? {
            switch self {
            case .halfHour: 1_800_000
            case .hour: 3_600_000
            case .day: 86_400_000
            case .always: nil
            }
        }
    }

    var member: FlowRecord?
    var generation: UInt64?
    public var id: String { host }
    public var host: String
    /// The host's registrable domain, as the kernel gives it; nil offers no wider scope.
    public var registrable: String? = nil
    /// The app that opened it; nil offers no scope of its own.
    public var app: Reroute.App? = nil
    /// The site as a whole, when it was chosen rather than one connection to it.
    public var site: Reroute.Site? = nil
    public var current: String
    public var outbound: String
    public var duration: Duration = .hour
    public var scope: Reroute.Scope = .exact
    public var position: Reroute.Position = .before(0)

    /// What the rule matches, as shown to the user.
    public var target: String { Reroute.target(host, registrable: registrable, scope: scope, app: app, site: site) }

    /// The scopes there are to choose from.
    public var scopes: [Reroute.Scope] {
        var scopes: [Reroute.Scope] = [.exact]
        if site != nil || !Reroute.isIP(host) && registrable != nil { scopes.append(.registrable) }
        if app != nil { scopes.append(.app) }
        return scopes
    }

    public func label(_ scope: Reroute.Scope) -> String {
        switch scope {
        case .exact: TextTable.text(.message, "reroute_exact", ["host": host])
        case .registrable:
            if let site, site.domains.count > 1 { TextTable.text(.message, "reroute_site", ["site": site.name]) }
            else { TextTable.text(.message, "reroute_domain", ["domain": site?.domains.first ?? registrable ?? host]) }
        case .app: TextTable.text(.message, "reroute_app", ["app": app?.name ?? ""])
        }
    }
}

extension KernelStore {
    /// Snapshot the existing indexes. The live list, history and inspector
    /// must agree even when a subscription doesn't create its own selector.
    struct FlowRoles: Equatable {
        let roles: [String: Catalog.Role]
        let types: [String: String]
        let catalog: [String: Catalog.TypeSpec]
        let owners: [String: String]

        subscript(tag: String) -> Catalog.Role? {
            guard let role = roles[tag] else { return owners[tag] == nil ? nil : .node }
            // A configured type missing from this kernel's catalog is not evidence of a proxy.
            if role == .node, types[tag].flatMap({ catalog[$0] }) == nil { return nil }
            return role
        }
    }

    var flowRoles: FlowRoles {
        let config = summary
        return FlowRoles(roles: config.roles, types: config.types, catalog: catalog.types,
                         owners: flowStateReady ? subscriptionOwner : [:])
    }

    public func isDirect(_ row: FlowRow) -> Bool {
        row.generation == flowGeneration && isDirect(row.outbound)
    }

    /// Whether the outbound is a direct one, shown green.
    public func isDirect(_ tag: String) -> Bool {
        summary.roles[tag] == .direct
    }

    package func words(_ problem: InsightProblem) -> ProblemWords {
        ProblemWords(problem, network: networkName, outbound: outboundName)
    }

    /// What the outbound or endpoint is for the interface, from the schema's catalog.
    public func role(_ tag: String) -> Catalog.Role? { summary.roles[tag] }

    /// What an outbound is called wherever a page says where connections go.
    public func outboundName(_ tag: String) -> String {
        Labels.outbound(tag)
    }

    /// The display name of a tag's type: `Naive`, `SOCKS5`, `选择组`.
    /// A group the configuration summary does not list yet still has its kind in the runtime state.
    public func typeLabel(_ tag: String) -> String? {
        (summary.types[tag] ?? subscriptionProtocols[tag]).map(catalog.label) ?? runtime?.groups[tag].map { catalog.label($0.kind.rawValue) }
    }

    /// Whether a node leaves its server's certificate unchecked.
    public func insecure(_ tag: String) -> Bool {
        summary.component(tag).map { $0.value["tls"]?["insecure"] == .bool(true) } ?? subscriptionInsecure.contains(tag)
    }

    /// The configuration's direct outbound.
    public var directOutbound: String {
        summary.roles.filter { $0.value == .direct }.keys.sorted().first ?? "direct"
    }

    /// Where "更改走向" points first: direct for proxied traffic; for direct traffic the
    /// proxy, which is `route.final` when that is not direct, else the first selector group.
    func preferredReroute(from current: String, final: String? = nil) -> String {
        let direct = directOutbound
        guard current == direct else { return direct }
        if let final, final != direct { return final }
        return groups.first ?? direct
    }

    /// Adds the draft's rule: over the running configuration for a while, or into it.
    func add(_ draft: RerouteDraft, rules: [JSONValue]) async {
        let ends = draft.duration != .always
        // The app's helpers are read from the disk.
        let rule = await Task.detached {
            Reroute.rule(
                host: draft.host, registrable: draft.registrable, scope: draft.scope, outbound: draft.outbound, rules: rules,
                app: draft.app, site: draft.site, ends: ends)
        }.value
        let blocked = role(draft.outbound) == .block
        let done = TextTable.text(
            .message, (blocked ? "reroute_blocked" : "rerouted") + (ends ? "" : "_always"),
            ["target": draft.target, "outbound": outboundName(draft.outbound), "duration": draft.duration.label])
        do {
            if ends {
                try await modify(
                    TextTable.text(.message, "history_rule_to", ["what": draft.target, "outbound": outboundName(draft.outbound)]), Reroute.patch(rule, position: draft.position), for: draft.duration,
                    base: draft.generation, policy: .disconnect, saying: done)
            } else {
                try await write(rule, for: draft.target, at: draft.position, base: draft.generation, saying: done)
            }
        } catch {
            actionError = L("没有改成：%@", KernelStore.message(error))
        }
    }

    /// Puts a rule into the configuration, a provider's once it is the user's own. Temporary rules
    /// for the same `target` end with it, in the same change.
    private func write(_ rule: JSONValue, for target: String, at position: Reroute.Position, base generation: UInt64?, saying done: String) async throws {
        let view = try await connection.call(Methods.configGet)
        let base = ChangeBase(view)
        guard view.generation == generation, view.file.fromFile, base.rulesKnown else { throw RuleConflict() }
        let list = RuleOrigin.list(effective: view.config, file: base.config, overlays: view.overlays, blocks: view.ruleBlocks ?? [])
        let at = if case .before(let i) = position { i } else { list.count }
        let ops = RuleChange.insert(list, file: Profile.rules(base.config), at: at, value: rule).write ?? []
        let replaced = view.overlays.filter { Reroute.rule(of: $0)?.target == target }.map(\.id)
        if isManaged {
            requestTakeover(with: ops, base: view.generation, doing: L("更改走向"), policy: .disconnect, replacing: replaced) { [weak self] in
                self?.actionError = L("没有改成：%@", $0)
            } then: { [weak self] in
                self?.onChanged?(done, nil)
            }
        } else {
            _ = try await connection.call(
                Methods.configWrite, WritePatch(actor: Self.actor, baseGeneration: view.generation, basePath: view.file.path, connectionPolicy: .disconnect,
                    patch: RuleChange.json(ops), replacesOverlays: replaced.isEmpty ? nil : replaced))
            onChanged?(done, nil)
        }
    }

    /// Puts a temporary modification into effect, and says so: `done`, or the note and how long.
    /// Its end treats the connections as `policy` says too.
    func modify(_ note: String, _ patch: String, for duration: RerouteDraft.Duration, base: UInt64?, policy: ConnectionPolicy? = nil, saying done: String? = nil) async throws {
        let added = try await connection.call(
            Methods.overlayAdd,
            NewOverlay(actor: KernelStore.actor, baseGeneration: base, connectionPolicy: policy, expiresInMs: duration.milliseconds, note: note, patch: patch))
        onChanged?(done ?? "\(note) · \(duration.label)", added.id)
    }

    /// Outbounds a host can be sent to: selector groups first, then the rest by name.
    public var rerouteTargets: [String] {
        let others = summary.roles.filter { $0.value != .group }.keys.sorted()
        return groups + others
    }
}

/// The logs page's data: what the kernel's buffer holds, then live entries, bounded.
@MainActor @Observable
public final class LogsModel {
    public var search = ""
    /// At the newest line; while another is read none is dropped above it.
    public var follow = true { didSet { if follow, !oldValue { trim() } } }
    public private(set) var entries: [LogEntry] = []
    /// Whether they were read once: before that there may be some.
    public private(set) var loaded = false
    /// The least severe level the kernel keeps.
    public private(set) var kept: LogLevel = .info
    public private(set) var capacity: UInt64 = 0
    public private(set) var reachedStart = false
    public private(set) var loadingEarlier = false
    public private(set) var arrivals = 0
    @ObservationIgnored private var pending: [LogEntry] = []
    @ObservationIgnored private var pendingTask: Task<Void, Never>?
    @ObservationIgnored private var refresh = 0
    @ObservationIgnored private var loading = false
    private var frozen: [LogEntry]?
    private var frozenStart = false
    @ObservationIgnored private var pageRequest = 0
    public private(set) var contextSequence: UInt64?

    /// A bounded local snapshot keeps context stable even when live entries roll off.
    public var paused: Bool { frozen != nil }
    public var displayed: [LogEntry] { frozen ?? entries }
    public var hasEarlier: Bool { !(paused ? frozenStart : reachedStart) && !displayed.isEmpty }

    public func pause() {
        guard !paused else { return }
        flush()
        frozen = entries
        frozenStart = reachedStart
        follow = false
    }

    /// Temporarily bypass the filter without destroying the query that found the event.
    public func showContext(around sequence: UInt64) {
        pause()
        contextSequence = sequence
    }

    public func returnToFilter() { contextSequence = nil }

    public func resume() {
        pageRequest += 1
        loadingEarlier = false
        contextSequence = nil
        frozen = nil
        arrivals = 0
        flush()
        follow = true
    }

    @ObservationIgnored public let store: KernelStore
    static let limit = 2000
    static let page: UInt32 = 500

    public init(store: KernelStore) {
        self.store = store
    }

    func attach() {
        store.setPageKinds("logs", [.log])
        Task { await load() }
    }

    func detach() {
        store.setPageKinds("logs", [])
        refresh += 1
        pageRequest += 1
        pendingTask?.cancel()
        pendingTask = nil
        pending.removeAll()
        loading = false
    }

    func load() async {
        refresh += 1
        let request = refresh
        loading = true
        pending.removeAll(keepingCapacity: true)
        // Events arriving during the read may be newer than its snapshot.
        defer {
            if refresh == request {
                loading = false
                flush()
            }
        }
        guard let list = try? await store.calls.call(Methods.logsRead, LogQuery(limit: Self.page)),
            request == refresh else { return }
        kept = list.level
        capacity = list.capacity
        loaded = true
        let new = list.entries.sorted { $0.seq < $1.seq }
        // Read again within one run of the kernel, it goes on from the lines there are.
        if let last = entries.last, new.contains(last) {
            pending = new.filter { $0.seq > last.seq }
            return
        }
        // Of more than was read in the meantime, or of another run, whose numbers begin again.
        if let last = entries.last, let first = new.first, first.seq > last.seq, paused || !follow {
            if !paused { (frozen, frozenStart) = (entries, reachedStart) }
            arrivals = Self.limit
        } else {
            if paused { resume() }
            read.removeAll(keepingCapacity: true)
            expanded.removeAll()
        }
        entries = LogBuffer.append([], new, limit: Self.limit)
        reachedStart = new.count < Int(Self.page)
    }

    public func loadEarlier() {
        guard !loadingEarlier, hasEarlier, let first = displayed.first else { return }
        pageRequest += 1
        let request = pageRequest
        loadingEarlier = true
        Task {
            defer { if request == pageRequest { loadingEarlier = false } }
            guard
                let list = try? await store.calls.call(
                    Methods.logsRead, LogQuery(beforeSeq: first.seq, limit: Self.page)),
                request == pageRequest, displayed.first?.seq == first.seq
            else { return }
            let older = LogBuffer.prepend(displayed, list.entries, limit: Self.limit)
            let start = list.entries.count < Int(Self.page) || older.first?.seq == first.seq
            if paused {
                frozen = older
                frozenStart = start
            } else {
                entries = older
                reachedStart = start
            }
        }
    }

    func received(_ entry: LogEntry) {
        guard entry.seq > (pending.last?.seq ?? 0) else { return }
        pending.append(entry)
        // Amortize trimming even when the main thread is saturated.
        if pending.count >= Self.limit * 2 { pending.removeFirst(Self.limit) }
        guard pendingTask == nil, !loading else { return }
        pendingTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
            self?.flush()
        }
    }

    private func flush() {
        pendingTask?.cancel()
        pendingTask = nil
        guard !loading, !pending.isEmpty else { return }
        defer { pending.removeAll(keepingCapacity: true) }
        let last = entries.last?.seq ?? 0
        guard let first = pending.firstIndex(where: { $0.seq > last }) else { return }
        let count = pending.count - first
        if paused { arrivals = min(Self.limit, arrivals + count) }
        // Someone who left the page scrolled up reads a snapshot in the end.
        if !paused, !follow, entries.count + count > Self.limit * 2 {
            frozen = entries
            frozenStart = reachedStart
            arrivals = min(Self.limit, count)
        }
        let room = paused || follow ? Self.limit : Self.limit * 2
        if entries.count + count > room { reachedStart = false }
        entries = LogBuffer.append(entries, pending, limit: room)
        if !paused, let oldest = entries.first?.seq, !expanded.isEmpty {
            expanded = expanded.filter { $0 >= oldest }
        }
    }

    /// Back to what is kept while the newest is shown.
    private func trim() {
        guard entries.count > Self.limit else { return }
        entries.removeFirst(entries.count - Self.limit)
        reachedStart = false
    }

    public func clearFilter() {
        search = ""
        kinds = Set(LogEvent.Kind.allCases)
        least = nil
    }

    // MARK: Events

    /// The least severe level shown, nil for every level the kernel keeps.
    public var least: LogLevel?
    /// The kinds shown.
    public var kinds: Set<LogEvent.Kind> = Set(LogEvent.Kind.allCases)
    /// The kernel's lines as they are, one per entry, in place of the events.
    public var raw = false
    /// Lines opened to their kernel lines and fields, by `LogLine.id`.
    public var expanded: Set<UInt64> = []
    /// Lines rendered once: an entry never changes.
    @ObservationIgnored private var read: [UInt64: LogEvent] = [:]

    public func event(_ e: LogEntry) -> LogEvent {
        if let known = read[e.seq] { return known }
        let event = LogEvent.of(e)
        read[e.seq] = event
        if read.count > Self.limit * 2 {
            let kept = Set(displayed.map(\.seq))
            read = read.filter { kept.contains($0.key) }
        }
        return event
    }

    /// The entries the filter and the search keep, with their events.
    public var matching: [(LogEntry, LogEvent)] {
        if contextSequence != nil { return displayed.map { ($0, event($0)) } }
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        return displayed.compactMap { e in
            if let least, !LogBuffer.shown(e.level, at: least) { return nil }
            let event = event(e)
            guard kinds.contains(event.kind) else { return nil }
            if !q.isEmpty {
                let found =
                    e.message.lowercased().contains(q) || event.text.lowercased().contains(q)
                    || event.fields.contains { $0.value.lowercased().contains(q) }
                if !found { return nil }
            }
            return (e, event)
        }
    }

    /// Whether the filter leaves anything out.
    public var filtered: Bool { least != nil || kinds.count != LogEvent.Kind.allCases.count }

    /// Changes what the kernel keeps, until it restarts.
    public func setKept(_ l: LogLevel) {
        Task {
            do {
                let change = try await store.connection.call(Methods.logsSetLevel, SetLogLevel(level: l))
                kept = change.level
            } catch {
                store.actionError = L("改日志级别失败：%@", KernelStore.message(error))
            }
        }
    }
}

/// A connection of the list, whose values change in place (`ConnectionsModel.revision`).
@MainActor
public final class LiveFlow {
    public let record: FlowRecord
    public let id: UInt64
    public var row: FlowRow
    var routeReads = 0

    init(_ row: FlowRow) {
        record = row.record
        id = row.id
        self.row = row
    }
}
