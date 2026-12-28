import Foundation
import RivuletControl

/// A kernel that answers from canned data shaped like the approved mockup, for screenshots
/// and tests. Names and addresses are placeholders.
public final class SampleKernel: KernelConnection, @unchecked Sendable {
    public let signals: AsyncStream<KernelSignal>
    private let emit: AsyncStream<KernelSignal>.Continuation
    let lock = NSLock()
    var responses: [String: any Sendable]
    /// Whether the configurations can be switched, made, renamed and deleted (``showProfiles(_:)``),
    /// and the rules changed.
    var changesProfiles = false
    /// The paired Mac lets this device follow (`SampleFollow`).
    var letsFollow = true
    /// No change of the paired devices is let through.
    public var refusesLinks = false
    /// Whether a login that was asked for comes through.
    public var logsIn = false
    /// How long each answer takes, for what a page shows until it comes.
    public var answersAfter = Duration.zero
    /// The sites' own icons for the pictures of the manual, a file for each named after its domain.
    public var siteIcons: URL?
    /// The day the insight window's answers are taken from (`showReport`).
    var report: SampleDay?
    /// What the authors of the rules wrote beside them and how often each matched, by what the
    /// rule is (`showRules`); what the file held before each write.
    var _ruleNotes: [String: RuleNote] = [:]
    var _ruleCounts: [String: HitCount] = [:]
    var versions: [UInt64: (file: FileLayer, notes: [String: RuleNote])] = [:]
    /// The rules of the configuration followed, which the file here does not have.
    var followedRules: [JSONValue]?
    var ruleNotes: [String: RuleNote] {
        get { lock.withLock { _ruleNotes } }
        set { lock.withLock { _ruleNotes = newValue } }
    }
    var ruleCounts: [String: HitCount] {
        get { lock.withLock { _ruleCounts } }
        set { lock.withLock { _ruleCounts = newValue } }
    }
    private var _calls: [String] = []
    private var overtaken = 0
    private var updateImage: Data?
    private var _subscriptions: [Set<EventKind>] = []

    /// Method names called so far.
    public var calls: [String] { lock.withLock { _calls } }
    private var _sent: [(String, String)] = []
    /// Each call's method and parameters as JSON, for tests to check what was asked.
    public var sent: [(method: String, params: String)] { lock.withLock { _sent } }
    /// Every subscription the store asked for, in order.
    public var subscriptions: [Set<EventKind>] { lock.withLock { _subscriptions } }

    public init(now: Date = Date()) {
        (signals, emit) = AsyncStream.makeStream(of: KernelSignal.self)
        var r = Self.responses(now: now)
        // The home page as in rule mode, unless a test or a screenshot asks for another case.
        let home = Self.home(.rule, state: r[Methods.stateGet.name] as? RuntimeState, info: r[Methods.daemonInfo.name] as? DaemonInfo, now: now)
        r.merge(home) { _, new in new }
        responses = r
    }

    public func start() async {
        emit.yield(.status(.connecting))
        emit.yield(.status(.open))
        emit.yield(.opened)
    }

    public func stop() async {
        emit.yield(.status(.stopped))
    }

    public func subscribe(_ kinds: Set<EventKind>) async {
        lock.withLock { _subscriptions.append(kinds) }
    }

    /// The answer of a method about the configuration `profile`, which is not in use; without
    /// one it answers as for the one in use.
    public func respond(_ method: String, for profile: String, with value: (any Sendable)?) {
        lock.withLock { responses["\(method)@\(profile)"] = value }
    }

    /// Replaces the canned answer of a method, or removes it for an absent report.
    public func respond(_ method: String, with value: (any Sendable)?) {
        lock.withLock { responses[method] = value }
    }

    func record(_ method: String, _ params: String) {
        lock.withLock {
            _calls.append(method)
            _sent.append((method, params))
        }
    }

    /// The answer `method` gets now, to derive another from.
    public func response<T>(_ method: String, as: T.Type) -> T? {
        lock.withLock { responses[method] as? T }
    }

    /// Has someone else change the device settings before each of the next `times` writes of them.
    public func overtakeDevice(_ times: Int) {
        lock.withLock { overtaken = times }
    }

    /// Reports a status change as a real connection would.
    public func send(_ signal: KernelSignal) {
        emit.yield(signal)
    }

    func select(_ selection: Selection) {
        lock.withLock {
            guard var state = responses[Methods.stateGet.name] as? RuntimeState else { return }
            state.selectors[selection.group] = selection.member
            responses[Methods.stateGet.name] = state
        }
    }

    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R {
        if answersAfter > .zero { try await Task.sleep(for: answersAfter) }
        if let site = (params as? InsightIconQuery)?.service, let file = siteIcons?.appending(path: site),
           let icon = InsightIcon(domain: site, image: try Data(contentsOf: file).base64EncodedString(), service: site) as? R { return icon }
        if lock.withLock({ changesProfiles }), let answer = try modify(method.name, params), let answer = answer as? R {
            record(method.name, (try? JSONEncoder().encode(params)).map { String(decoding: $0, as: UTF8.self) } ?? "")
            return answer
        }
        let value: (any Sendable)? = lock.withLock {
            _calls.append(method.name)
            if method.name == Methods.deviceSet.name, overtaken > 0 {
                overtaken -= 1
                return RpcError(code: ErrorCode.generationConflict, message: "generation conflict")
            }
            // Taking over ends the provider's management.
            if let p = params as? Takeover {
                let of = p.profile.map { "@\($0)" } ?? ""
                responses["provided" + of] = responses.removeValue(forKey: Methods.managedStatus.name + of)
                if changesProfiles { ownProfile(p.profile) }
            }
            if let p = params as? HandBack {
                let of = p.profile.map { "@\($0)" } ?? ""
                responses[Methods.managedStatus.name + of] = responses.removeValue(forKey: "provided" + of)
                if changesProfiles { handBackProfile(p.profile) }
            }
            if let data = try? JSONEncoder().encode(params) {
                _sent.append((method.name, String(decoding: data, as: UTF8.self)))
            }
            if let profile = Self.profile(params), let answer = responses["\(method.name)@\(profile)"] {
                if let q = params as? ConfigQuery, let view = answer as? ConfigView { return Self.page(view, q) }
                return answer
            }
            if let gone = gone(params) { return gone }
            if let q = params as? ConfigQuery, let view = responses[method.name] as? ConfigView {
                return Self.page(responses["\(method.name).\(q.generation ?? view.generation)"] as? ConfigView ?? Self.version(view, q.generation), q)
            }
            if let error = responses[method.name] as? RpcError { return error }
            if let p = params as? UpdateSettings, var status = responses[Methods.updateStatus.name] as? AppUpdate {
                status.daily = p.daily
                responses[Methods.updateStatus.name] = status
                return status
            }
            if let report, let answer = Self.answer(report, params) { return answer }
            if let q = params as? LogQuery, var list = responses[method.name] as? LogList {
                list.entries = Array(list.entries.filter { $0.seq < q.beforeSeq ?? .max }.suffix(Int(q.limit)))
                return list
            }
            if method.name == Methods.trafficHistory.name, let q = params as? TrafficQuery {
                return responses["traffic.history.\(q.resolution.rawValue)"]
            }
            if method.name == Methods.trafficMinute.name, let q = params as? TrafficMinuteQuery,
                responses[method.name] == nil,
                let history = responses["traffic.history.minute"] as? TrafficHistory,
                let list = responses[Methods.flowsList.name] as? FlowList {
                var point = history.points.first { $0.timeMs == q.timeMs }
                let now = UInt64(Date().timeIntervalSince1970 * 1000)
                if q.timeMs == (now - 1) / 60_000 * 60_000 {
                    point = point ?? history.points.last
                    point?.timeMs = q.timeMs
                    point?.intervalMs = max(1, now - q.timeMs)
                }
                return Self.minute(point, flows: list.flows)
            }
            if responses[method.name] == nil, let answer = Self.kept(params) { return answer }
            // The sample answer, for whatever target was asked.
            if method.name == Methods.diagnoseRun.name, let q = params as? DiagnoseRequest, var d = responses[method.name] as? Diagnosis {
                d.target = q.target.contains(":") ? q.target : "\(q.target):443"
                return d
            }
            if method.name == Methods.flowsList.name, let page = params as? FlowPage {
                let key = page.scope == .active || page.scope == nil ? method.name : "\(method.name).\(page.scope!.rawValue)"
                if let list = responses[key] as? FlowList { return Self.page(list, page) }
                // Anything else at a scope's own key: that read fails.
                if key != method.name, let other = responses[key] { return other }
            }
            return responses[method.name]
        }
        if let error = value as? RpcError { throw error }
        // The change it was taken over for.
        if let p = params as? Takeover, p.profile == nil, p.patch != nil, lock.withLock({ changesProfiles }),
           let written = try modify(Methods.configWrite.name, WritePatch(actor: p.actor, patch: p.patch, replacesOverlays: p.replacesOverlays)) as? R { return written }
        if let value = routed(params, value) as? R { return value }
        if method.name == Methods.selectorSelect.name, let sel = params as? Selection { select(sel) }
        if method.name == Methods.captureSet.name, let update = params as? CaptureUpdate {
            let status = lock.withLock {
                var desired = (responses[Methods.captureGet.name] as? CaptureStatus)?.desired ?? CaptureSettings()
                if let on = update.systemProxy { desired.systemProxy = on }
                if let on = update.tun { desired.tun = on }
                desired.inbound = desired.systemProxy ? update.inbound ?? desired.inbound ?? "mixed-in" : nil
                let status = Self.capture(desired: desired)
                responses[Methods.captureGet.name] = status
                return status
            }
            if let status = status as? R { return status }
        }
        // Standby: nothing captures, the saved switches stay; announced as the kernel does.
        if method.name == Methods.standbySet.name, let request = params as? Standby {
            let status = lock.withLock {
                let desired = (responses[Methods.captureGet.name] as? CaptureStatus)?.desired ?? CaptureSettings()
                var status = Self.capture(
                    desired: desired, actual: request.standby ? CaptureActual(systemProxy: false, tun: false) : nil)
                if request.standby {
                    status.code = nil
                    status.reason = nil
                    status.params = [:]
                }
                status.standby = request.standby
                responses[Methods.captureGet.name] = status
                if var info = responses[Methods.daemonInfo.name] as? DaemonInfo {
                    info.activeSinceMs = request.standby ? nil : info.standby == true ? UInt64(Date().timeIntervalSince1970 * 1000) : info.activeSinceMs
                    info.standby = request.standby
                    info.listeners = request.standby ? [] : info.listeners
                    responses[Methods.daemonInfo.name] = info
                }
                return status
            }
            push(.captureChanged(CaptureChange(external: false, status: status)))
            if let answer = request as? R { return answer }
        }
        // Names the current network as the kernel would, and announces it.
        if method.name == Methods.networkSetName.name, let naming = params as? NetworkNaming {
            let named: NetworkIdentity? = lock.withLock {
                guard var info = responses[Methods.daemonInfo.name] as? DaemonInfo, var n = info.network,
                    naming.network == n.id || naming.network == "current"
                else { return nil }
                if let name = naming.name, !name.isEmpty {
                    n.name = name
                    n.nameSource = .user
                } else if let wifi = n.wifiName {
                    n.name = wifi
                    n.nameSource = .wifi
                } else {
                    n.name = n.gateway.map { "Wi-Fi · \($0)" } ?? "Wi-Fi"
                    n.nameSource = .derived
                }
                info.network = n
                responses[Methods.daemonInfo.name] = info
                return n
            }
            guard let named else { throw RpcError(code: ErrorCode.notFound, message: "no network \(naming.network)") }
            push(.networkNamed(named))
            if let answer = named as? R { return answer }
        }
        if method.name == Methods.subscriptionPreview.name, let p = params as? SubscriptionPreview {
            guard p.name == "airport" else { throw RpcError(code: ErrorCode.notFound, message: "no subscription '\(p.name)'") }
            return SubscriptionPreviewResult(process: try Self.process(p.process).effects) as! R
        }
        if method.name == Methods.modeSet.name, let m = params as? Mode {
            lock.withLock {
                if var state = responses[Methods.stateGet.name] as? RuntimeState {
                    state.mode = m.mode
                    responses[Methods.stateGet.name] = state
                }
            }
        }
        if let answer = try link(method.name, params) {
            if let answer = answer as? R { return answer }
        }
        if R.self == Empty.self { return Empty() as! R }
        throw RpcError(code: ErrorCode.unsupported, message: "sample kernel has no \(method.name)")
    }

    /// The configuration a call names.
    static func profile<P>(_ params: P) -> String? {
        switch params {
        case let p as ConfigQuery: p.profile
        case let p as ProfileQuery: p.profile
        case let p as PlanRequest: p.profile
        case let p as WritePatch: p.profile
        case let p as Takeover: p.profile
        case let p as HandBack: p.profile
        case let p as Rollback: p.profile
        case let p as SubscriptionUpdate: p.profile
        default: nil
        }
    }

    /// A page of a configuration as the kernel cuts it, small enough that every reader has
    /// to put several together.
    static func page(_ view: ConfigView, _ q: ConfigQuery) -> (any Sendable)? {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        guard let text = try? encoder.encode(view) else { return nil }
        let start = min(Int(q.offset), text.count)
        var end = min(start + 8192, text.count)
        while end < text.count, text[end] & 0xC0 == 0x80 { end -= 1 }
        return ConfigPage(
            generation: view.generation, next: end < text.count ? UInt64(end) : nil, revision: "\(view.generation).\(text.hashValue)",
            text: String(decoding: text[start..<end], as: UTF8.self))
    }

    /// An earlier version: without the last rule there is now.
    static func version(_ view: ConfigView, _ generation: UInt64?) -> ConfigView {
        guard let generation, generation != view.generation else { return view }
        var view = view
        if case .object(var fields) = view.config {
            fields["rules"] = fields["rules"]?.arrayValue.map { .array(Array($0.dropLast())) }
            view.config = .object(fields)
        }
        view.generation = generation
        view.file = FileLayer(config: view.config, fromFile: false)
        view.managedSections = nil
        return view
    }

    private var _waiting: [String: Data] = [:]
    private var _sentFiles: [String: Data] = [:]

    /// Files waiting in the sample inbox, by name.
    public var waiting: [String: Data] { lock.withLock { _waiting } }
    /// What the app sent, by file name.
    public var sentFiles: [String: Data] { lock.withLock { _sentFiles } }

    /// Puts a file in the sample inbox, as if a device had sent it.
    public func receive(_ name: String, _ content: Data) {
        lock.withLock {
            _waiting[name] = content
            relist()
        }
    }

    /// Answers `tailscale.file.list` from the inbox; the lock is held.
    private func relist() {
        responses[Methods.tailscaleFileList.name] = _waiting.keys.sorted().map {
            TaildropFile(filename: $0, name: "ts", receivedMs: 0, size: UInt64(_waiting[$0]!.count))
        }
    }

    /// Takes waiting files into the passed descriptor and reads sent ones from it, as the
    /// kernel does.
    public func call<P, R>(_ method: RPCMethod<P, R>, _ params: P, passing fd: Int32, timeout: Duration) async throws -> R {
        lock.withLock { _calls.append(method.name) }
        let handle = FileHandle(fileDescriptor: dup(fd), closeOnDealloc: true)
        if method.name == Methods.tailscaleFileTake.name, let take = params as? TaildropTake {
            let content: Data? = lock.withLock {
                let content = _waiting.removeValue(forKey: take.filename)
                relist()
                return content
            }
            guard let content else {
                throw RpcError(code: ErrorCode.notFound, message: "no waiting file '\(take.filename)'")
            }
            try handle.write(contentsOf: content)
            return TaildropTaken(size: UInt64(content.count)) as! R
        }
        if method.name == Methods.tailscaleFileSend.name, let send = params as? TaildropSend {
            let content = try handle.readToEnd() ?? Data()
            lock.withLock { _sentFiles[send.filename] = content }
            return TaildropSendStarted(id: send.id ?? "sample") as! R
        }
        if method.name == Methods.updateTake.name, let image = lock.withLock({ updateImage }) {
            try handle.write(contentsOf: image)
            return Empty() as! R
        }
        throw RpcError(code: ErrorCode.unsupported, message: "sample kernel has no \(method.name)")
    }

    private static func minute(_ point: TrafficPoint?, flows: [Flow]) -> TrafficMinute {
        var rest = TrafficBytes(downloadedBytes: point?.downloadedBytes ?? 0, uploadedBytes: point?.uploadedBytes ?? 0)
        guard let point else { return TrafficMinute(flows: [], other: rest) }
        let apps: [(String?, String?, UInt64, UInt64)] = [
            ("Safari", "example.com", 38, 10), ("Xcode", "example.net", 24, 58),
            ("Safari", "example.org", 19, 3), (nil, nil, 2, 4), ("QuickTime Player", "example.com", 12, 2),
            ("Mail", "example.org", 3, 20),
        ]
        var items: [TrafficContribution] = []
        for (flow, info) in zip(flows, apps) where flow.startedMs < point.timeMs + point.intervalMs {
            let down = point.downloadedBytes / 100 * info.2
            let up = point.uploadedBytes / 100 * info.3
            rest.downloadedBytes -= down
            rest.uploadedBytes -= up
            items.append(TrafficContribution(
                app: info.0, downloadedBytes: down, generation: flow.generation, id: flow.id,
                networkId: flow.networkId, outbound: flow.route.outbound,
                service: flow.service ?? info.1, startedMs: flow.startedMs, uploadedBytes: up))
        }
        func sample(_ down: UInt64, _ up: UInt64) -> TrafficSlice {
            let span = min(1000, max(1, point.intervalMs))
            let rows = items.map { row in
                var sample = row
                sample.downloadedBytes = UInt64(Double(down) * Double(row.downloadedBytes) / Double(max(1, point.downloadedBytes)))
                sample.uploadedBytes = UInt64(Double(up) * Double(row.uploadedBytes) / Double(max(1, point.uploadedBytes)))
                return sample
            }
            return TrafficSlice(flows: rows, intervalMs: span, timeMs: point.timeMs + max(span, point.intervalMs) - span,
                total: TrafficBytes(downloadedBytes: down, uploadedBytes: up))
        }
        let down = point.downloadedBytes / max(1, point.intervalMs / 1000)
        let up = point.uploadedBytes / max(1, point.intervalMs / 1000)
        return TrafficMinute(downloadPeak: sample(point.peakDownloadRate ?? down, up), flows: items, latest: sample(down, up),
            other: rest, point: point, uploadPeak: sample(down, point.peakUploadRate ?? up))
    }

    /// Sorts and pages the canned flows as the kernel would.
    static func page(_ list: FlowList, _ page: FlowPage) -> FlowList {
        var flows = list.flows
        if let id = page.filter?.id { flows = flows.filter { $0.id == id } }
        if let key = page.filter?.session {
            flows = flows.filter { $0.detail?.session?.id == key.id && $0.detail?.session?.establishedMs == key.establishedMs }
        }
        if let since = page.sinceMs { flows = flows.filter { ($0.endedMs ?? $0.startedMs) >= since } }
        if let until = page.untilMs { flows = flows.filter { ($0.endedMs ?? $0.startedMs) < until } }
        if let network = page.filter?.networkId { flows = flows.filter { $0.networkId == network } }
        if let service = page.filter?.service { flows = flows.filter { ($0.service ?? $0.registrableDomain) == service } }
        if let app = page.filter?.app { flows = flows.filter { $0.app == app } }
        if let outbound = page.filter?.outbound { flows = flows.filter { $0.route.outbound == outbound } }
        if let transport = page.filter?.network { flows = flows.filter { $0.network == transport } }
        // The kernel's total counts the matches; the canned one stands when nothing narrows.
        let narrowed = page.filter?.session != nil || page.filter?.service != nil || page.filter?.transferIssue == true || page.filter?.app != nil || page.untilMs != nil || page.filter?.outbound != nil || page.filter?.networkId != nil
        if page.sort == .rate {
            flows = flows.enumerated().sorted {
                let (a, b) = ($0.element.uploadRate + $0.element.downloadRate, $1.element.uploadRate + $1.element.downloadRate)
                return a != b ? a > b : $0.offset < $1.offset
            }.map(\.element)
        }
        return FlowList(
            flows: Array(flows.dropFirst(Int(page.offset)).prefix(Int(page.limit))), total: narrowed ? UInt64(flows.count) : list.total)
    }

    /// What the sample kernel holds for the user's attention: a node down, a rule set
    /// without content, a subscription about to expire and a service failing.
    public static func attention(now: Date) -> [AttentionItem] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        func item(
            _ payload: AttentionItem.Payload, _ key: String, _ level: AttentionLevel, buttons: [ConclusionButton]? = nil, ago minutes: UInt64
        ) -> AttentionItem {
            AttentionItem(
                payload: payload, buttons: buttons, conclusionLevel: level == .diagnosis || level == .headsUp ? .tellsWhy : .needsYou, key: key,
                level: level, sinceMs: nowMs - minutes * 60_000, text: "conclusion." + payload.kind, updatedMs: nowMs - minutes * 60_000)
        }
        return [
            item(
                .nodeDown(AttentionNodeDown(failures: 4, group: "proxy", outbound: "us-naive", stage: .tls, windowMs: 12_000)),
                "node_down:us-naive", .connectivity, buttons: [.openGroup], ago: 2),
            item(
                .ruleSetEmpty(AttentionRuleSetEmpty(category: .timeout, ruleSet: "ads")), "rule_set_empty:ads", .needsAction, buttons: [.openRuleSet],
                ago: 20),
            item(
                .subscriptionExpiring(AttentionSubscriptionExpiry(expireMs: nowMs + 2 * 86_400_000, subscription: "airport")),
                "subscription_expiring:airport", .needsAction, buttons: [.openSubscription], ago: 300),
            item(
                .serviceDown(AttentionServiceDown(failureRate: 0.75, network: "n-home", outbounds: ["tokyo-naive", "us-naive"], service: "youtube.com")),
                "service_down:YouTube", .diagnosis, ago: 6),
        ]
    }

    /// Nothing holds; `arriving`, a slow node, one that fails and a login follow each other.
    public func showNotices(arriving: Bool) {
        respond(Methods.attentionList.name, with: [AttentionItem]())
        respond(Methods.conclusionsList.name, with: [Conclusion]())
        guard arriving else { return }
        Task {
            func raise(after seconds: Double, _ payload: AttentionItem.Payload, _ key: String, _ level: AttentionLevel, _ button: ConclusionButton) async {
                try? await Task.sleep(for: .seconds(seconds))
                let now = UInt64(Date().timeIntervalSince1970 * 1000)
                push(.attentionRaised(AttentionItem(
                    payload: payload, buttons: [button], conclusionLevel: level == .diagnosis ? .tellsWhy : .needsYou, key: key, level: level,
                    sinceMs: now, text: "conclusion." + payload.kind, updatedMs: now)))
            }
            await raise(
                after: 5, .nodeSlow(.init(group: "proxy", medianMs: 118, network: "n-home", outbound: "tokyo-naive", referenceMedianMs: 74, stage: .nodeRtt, states: [.slower])),
                "node_slow:tokyo-naive", .diagnosis, .openGroup)
            await raise(
                after: 7, .nodeDown(.init(failures: 4, group: "proxy", outbound: "us-naive", stage: .tls, windowMs: 12_000)),
                "node_down:us-naive", .connectivity, .openGroup)
            await raise(
                after: 7, .ruleSetEmpty(.init(category: .timeout, ruleSet: "ads")), "rule_set_empty:ads", .needsAction, .openRuleSet)
        }
    }

    /// The package `update.take` writes.
    func give(_ image: Data?) { lock.withLock { updateImage = image } }

    /// Files arrive one after another from a device, `count` of them.
    public func showFiles(_ count: Int) {
        Task {
            try? await Task.sleep(for: .seconds(4))
            for i in 1...max(1, count) {
                let name = "IMG_\(2040 + i).jpg"
                receive(name, Data(repeating: 0, count: 2_400_000))
                push(.taildropReceived(TaildropReceived(filename: name, from: "mac.tailnet.example", name: "ts", size: 2_400_000)))
            }
        }
    }

    /// Counts a second each second from now on, as a kernel does: the canned minute over again.
    public func keepCounting() {
        guard let minute = response("traffic.history.second", as: TrafficHistory.self)?.points, !minute.isEmpty else { return }
        Task { [weak self] in
            var i = 0
            while let self {
                self.count(minute, i)
                i += 1
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func count(_ minute: [TrafficPoint], _ i: Int) {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        // Read once more, it ends now.
        var last = (0..<minute.count).map { back in
            var point = minute[(i + minute.count - 1 - back) % minute.count]
            point.timeMs = now - UInt64(back) * 1000
            return point
        }
        last.reverse()
        respond("traffic.history.second", with: TrafficHistory(points: last, resolution: .second))
        push(.trafficTotal(last[last.count - 1]))
    }

    /// Tells of something, by default in the generation in effect.
    public func push(_ payload: Notice.Payload, generation: UInt64? = nil) {
        let now = generation ?? response(Methods.daemonInfo.name, as: DaemonInfo.self)?.generation ?? 52
        emit.yield(.update(.event(Notice(payload: payload, generation: now))))
    }


    /// The sample's rule sets; with `failing`, the ads list failed its last update (the
    /// screenshots show that; the store would raise an alert for it at start).
    /// The reason code a kernel sends with a flow's end.
    static func endCode(_ r: FlowEndReason) -> ReasonCode {
        switch r {
        case .completed: .flowCompleted
        case .idleTimeout: .flowIdleTimeout
        case .closed: .flowClosed
        case .reload: .flowReload
        case .selectorChanged: .flowSelectorChanged
        case .shutdown: .flowShutdown
        case .error, .unknown: .flowRelayFailed
        }
    }

    static func endParams(_ r: FlowEndReason) -> [String: JSONValue] {
        r == .error ? ["side": .string("download"), "io_kind": .string("connection reset")] : [:]
    }

    /// One short address and one longer than a form's row.
    static func ruleSetAddress(_ name: String) -> String {
        "https://" + (name == "cn" ? "rules.example.com/sing-box/geosite/release/cn-domains-and-addresses.srs" : "example.com/rules/\(name).srs")
    }

    public static func ruleSets(now: Date, failing: Bool) -> [RuleSetStatus] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        return [
            RuleSetStatus(
                checkedAtMs: nowMs - 3_600_000, entries: 1,
                format: "binary", items: RuleSetItems(domain: 12_480, domainKeyword: 30, domainRegex: 0, domainSuffix: 48_211, ipCidr: 0, sourceIpCidr: 0),
                name: "cn", nextUpdateMs: nowMs + 20 * 3_600_000, result: .notModified, source: ruleSetAddress("cn"), type: .remote,
                updateIntervalMs: 86_400_000, updatedAtMs: nowMs - 3 * 86_400_000),
            RuleSetStatus(
                category: failing ? .connect : nil, checkedAtMs: nowMs - 600_000, code: failing ? .downloadConnect : nil, entries: 1,
                error: failing ? "connect: connection refused" : nil,
                format: "binary", items: RuleSetItems(domain: 3_102, domainKeyword: 0, domainRegex: 0, domainSuffix: 81_533, ipCidr: 0, sourceIpCidr: 0),
                name: "ads", nextUpdateMs: nowMs + 50 * 60_000, params: failing ? [:] : nil,
                result: failing ? .failed : .notModified, source: ruleSetAddress("ads"), type: .remote,
                updateIntervalMs: 86_400_000, updatedAtMs: nowMs - 2 * 86_400_000),
            RuleSetStatus(
                entries: 14, format: "source", items: RuleSetItems(domain: 0, domainKeyword: 0, domainRegex: 0, domainSuffix: 9, ipCidr: 5, sourceIpCidr: 0),
                name: "lan", path: "rules/lan.json", source: "rules/lan.json", type: .local, updatedAtMs: nowMs - 9 * 86_400_000),
        ]
    }

    /// Nodes of every kind, with made-up servers and secrets.
    static let sampleNodes: [JSONValue] = {
        func node(_ name: String, _ type: String, _ server: String, _ port: Int, _ extra: [String: JSONValue] = [:]) -> JSONValue {
            .object(["name": .string(name), "type": .string(type), "server": .string("\(server):\(port)")].merging(extra) { a, _ in a })
        }
        let tls: JSONValue = .object(["server_name": .string("cdn.example.com")])
        return [
            node("tokyo-naive", "naive", "tokyo.example.com", 443, [
                "username": .string("alice"), "password": .string("correct-horse-battery"), "tls": tls,
            ]),
            node("tokyo-snell6", "snell", "203.0.113.6", 6160, ["psk": .string("snell-psk-sample"), "version": .number(6)]),
            node("hk-naive", "naive", "hk.example.com", 443, ["username": .string("alice"), "password": .string("hk-password")]),
            node("sg-naive", "naive", "sg.example.com", 443, ["username": .string("alice"), "password": .string("sg-password")]),
            node("us-naive", "naive", "us.example.com", 443, ["username": .string("alice"), "password": .string("us-password")]),
            node("hk-ss", "shadowsocks", "hk2.example.com", 8388, [
                "method": .string("2022-blake3-aes-128-gcm"), "password": .string("c2FtcGxlLWtleS0xNg=="),
            ]),
            node("sg-anytls", "anytls", "sg2.example.com", 443, ["password": .string("anytls-sample"), "tls": tls]),
            node("hk-vless", "vless", "hk3.example.com", 443, ["uuid": .string("12345678-1234-4234-8234-123456789abc")]),
            node("sg-hysteria2", "hysteria2", "sg3.example.com", 443, ["password": .string("hysteria2-sample"), "tls": tls]),
            node("home-socks", "socks", "192.168.1.10", 1080, ["username": .string("bob"), "password": .string("socks-sample")]),
            node("office-http", "http", "proxy.example.org", 8080),
            node("tokyo-masque", "masque", "tokyo2.example.org", 443, ["username": .string("guest"), "password": .string("masque-sample")]),
            node("us-trusttunnel", "trusttunnel", "us2.example.org", 443, ["username": .string("alice"), "password": .string("trusttunnel-sample")]),
            node("sg-trojan", "trojan", "sg4.example.org", 443, ["password": .string("trojan-sample")]),
            node("hk-vmess", "vmess", "hk4.example.org", 443, [
                "uuid": .string("00000000-0000-4000-8000-000000000001"), "tls": .object(["enabled": .bool(true)]),
            ]),
            node("tokyo-tuic", "tuic", "tokyo3.example.org", 443, [
                "uuid": .string("00000000-0000-4000-8000-000000000002"), "password": .string("tuic-sample"),
            ]),
        ]
    }()

    /// This device's sample settings: the local proxy on, the panel off, the Tailscale
    /// endpoint named here, the WireGuard one without its keys.
    public static let device = DeviceSettings(
        generation: 52,
        settings: .object([
            "capture": .object(["tun": .bool(true)]),
            "proxy": .object(["name": .string("mixed-in"), "port": .number(7488)]),
            "endpoints": .object(["ts": .object(["hostname": .string("mac")])]),
        ]))

    /// The sample WireGuard endpoint's peers' public keys.
    public static let wireGuardPeers = [
        "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=", "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=",
    ]

    /// This device's settings with the WireGuard endpoint's keys and address set: it works.
    public static let wireGuardDevice: DeviceSettings = {
        var s = device.settings.objectValue ?? [:]
        var endpoints = s["endpoints"]?.objectValue ?? [:]
        endpoints["wg"] = .object([
            "private_key": .string("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk="),
            "address": .array([.string("10.8.0.2/32")]),
            "listen_port": .number(51820),
            "peers": .object([wireGuardPeers[0]: .object(["pre_shared_key": .string("FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=")])]),
        ])
        s["endpoints"] = .object(endpoints)
        return DeviceSettings(generation: 52, settings: .object(s))
    }()

    /// The WireGuard endpoint running as the kernel reports it: its bound port, the first
    /// peer shaking hands a moment ago and the second gone quiet.
    public static func wireGuardRunning(now: Date = Date()) -> ComponentStatus {
        let ms = UInt64(now.timeIntervalSince1970 * 1000)
        return ComponentStatus(
            kind: "endpoint", listenPort: 51820, name: "wg",
            peers: [
                EndpointPeer(lastHandshakeMs: ms - 38_000, online: true, publicKey: wireGuardPeers[0], rxBytes: 1_212_000_000, txBytes: 94_500_000),
                EndpointPeer(lastHandshakeMs: ms - 1_560_000, online: false, publicKey: wireGuardPeers[1], rxBytes: 27_800_000, txBytes: 1_460_000),
            ],
            status: "running")
    }

    /// Answers from now on as if the WireGuard endpoint had its keys and runs, with traffic.
    public func showWireGuardWorking(now: Date = Date()) {
        respond(Methods.deviceGet.name, with: Self.wireGuardDevice)
        if var state = response(Methods.stateGet.name, as: RuntimeState.self) {
            state.components = state.components.filter { $0.name != "wg" } + [Self.wireGuardRunning(now: now)]
            respond(Methods.stateGet.name, with: state)
        }
        if var stats = response(Methods.statsGet.name, as: Stats.self) {
            stats.outbounds.append(OutboundStats(activeFlows: 4, downloadedBytes: 1_240_000_000, name: "wg", uploadedBytes: 96_000_000))
            respond(Methods.statsGet.name, with: stats)
        }
    }

    /// The Tailscale endpoint waiting for its login.
    public static let tailscaleLogin = TailscaleStatus(
        loginUrl: "https://login.tailscale.com/a/1f2e3d4c", name: "ts", state: .needsLogin)

    /// `config` with no endpoints, in the effective configuration and in its file.
    public static func withoutEndpoints(_ config: ConfigView) -> ConfigView {
        func without(_ v: JSONValue) -> JSONValue {
            guard case .object(var o) = v else { return v }
            o["endpoints"] = nil
            return .object(o)
        }
        var c = config
        c.config = without(c.config)
        c.file.config = without(c.file.config)
        return c
    }

    /// Answers from now on as if the Tailscale endpoint waited for its login.
    public func showTailscaleLogin() {
        respond(Methods.tailscaleStatus.name, with: [Self.tailscaleLogin])
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let item = AttentionItem(
            payload: .tailscaleNeedsLogin(.init(endpoint: Self.tailscaleLogin.name)), buttons: [.login], conclusionLevel: .needsYou,
            key: "tailscale_needs_login:\(Self.tailscaleLogin.name)", level: .needsAction, sinceMs: now, text: "conclusion.tailscale_needs_login", updatedMs: now)
        respond(Methods.attentionList.name, with: (response(Methods.attentionList.name, as: [AttentionItem].self) ?? []) + [item])
    }

    /// Answers from now on as on the current network with this name, or, without one, on a
    /// Wi-Fi network whose name the system withholds.
    public func showNetwork(named name: String?) {
        guard var info = response(Methods.daemonInfo.name, as: DaemonInfo.self), var n = info.network else { return }
        n.wifiName = name
        n.name = name ?? "Wi-Fi"
        n.nameSource = name == nil ? .derived : .wifi
        info.network = n
        respond(Methods.daemonInfo.name, with: info)
    }

    /// Answers from now on with a configuration without endpoints.
    public func showNoEndpoints() {
        if let c = response(Methods.configGet.name, as: ConfigView.self) {
            respond(Methods.configGet.name, with: Self.withoutEndpoints(c))
        }
        respond(Methods.tailscaleStatus.name, with: [TailscaleStatus]())
    }

    /// A wg-quick file as a VPN provider hands it out.
    public static let wireGuardConf = """
        [Interface]
        PrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=
        Address = 10.66.0.9/32, fd66::9/128
        DNS = 10.66.0.1

        [Peer]
        PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=
        AllowedIPs = 0.0.0.0/0, ::/0
        Endpoint = vpn.example.net:51820
        PersistentKeepalive = 25
        """

    /// The sample groups.
    static let sampleGroups: [JSONValue] = [
        .object(["name": .string("proxy"), "members": .array([
            "tokyo-naive", "tokyo-snell6", "hk-naive", "sg-naive", "us-naive",
        ].map(JSONValue.string))]),
        .object(["name": .string("udp"), "members": .array(["tokyo-snell6", "direct"].map(JSONValue.string))]),
    ]

    /// The sample node source and what its cleaning did.
    static let sourceNodes = ["airport/HK 01", "airport/HK 02", "airport/JP 01", "airport/SG 01", "airport/US 01"]

    static let sampleSource: JSONValue = .object([
        "type": .string("remote"), "name": .string("airport"), "url": .string("https://example.com/sub?token=REPLACE_ME"),
        "process": .array([
            .object(["exclude": .string("倍率|x[2-9]")]),
            .object([
                "rename": .array([
                    .object(["pattern": .string("^🇭🇰 香港"), "replace": .string("HK")]),
                    .object(["pattern": .string("^🇯🇵 日本"), "replace": .string("JP")]),
                ])
            ]),
            .object(["dedupe": .bool(true)]),
            .object(["sort": .string("name")]),
        ]),
    ])

    /// The source's nodes as downloaded, before its steps: three over the rate the steps
    /// exclude, three names they rename, one duplicate, and an order the sort changes.
    static let rawSourceNodes = [
        "🇭🇰 香港 01", "HK 03 倍率2", "🇭🇰 香港 02", "🇯🇵 日本 01", "JP 02 x3", "US 01", "US 02 倍率5", "SG 01", "SG 01",
    ]

    /// Runs cleaning steps on the raw nodes as the kernel would, for `subscription.preview`.
    static func process(_ steps: [ProcessStep]) throws -> (names: [String], effects: [ProcessEffect]) {
        func regex(_ pattern: String) throws -> NSRegularExpression {
            do { return try NSRegularExpression(pattern: pattern) } catch {
                throw RpcError(code: -32602, message: "invalid regex '\(pattern)'")
            }
        }
        func matches(_ r: NSRegularExpression, _ s: String) -> Bool {
            r.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil
        }
        var names = rawSourceNodes
        var effects: [ProcessEffect] = []
        for step in steps {
            let before = names
            switch step {
            case .include(let p):
                let r = try regex(p)
                names = names.filter { matches(r, $0) }
                effects.append(.include(UInt(before.count - names.count)))
            case .exclude(let p):
                let r = try regex(p)
                names = names.filter { !matches(r, $0) }
                effects.append(.exclude(UInt(before.count - names.count)))
            case .rename(let rules):
                let compiled = try rules.map { (try regex($0.pattern), $0.replace) }
                var changed: [NameChange] = []
                names = names.map { name in
                    var out = name
                    for (r, replace) in compiled {
                        out = r.stringByReplacingMatches(in: out, range: NSRange(out.startIndex..., in: out), withTemplate: replace)
                    }
                    if out != name { changed.append(NameChange(after: out, before: name)) }
                    return out
                }
                effects.append(.rename(RenameEffect(changed: changed, errors: 0)))
            case .dedupe:
                var seen: Set<String> = []
                names = names.filter { seen.insert($0).inserted }
                effects.append(.dedupe(UInt(before.count - names.count)))
            case .sort(let order):
                if order == .name { names.sort() }
                effects.append(.sort(SortEffect(moved: UInt(zip(before, names).filter { $0 != $1 }.count), order: order)))
            }
        }
        return (names, effects)
    }

    public static func sourceStatus(now: Date) -> SubscriptionStatus {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let gib: UInt64 = 1 << 30
        return SubscriptionStatus(
            name: "airport", nextUpdateMs: nowMs + 9 * 3_600_000,
            nodes: UInt(sourceNodes.count),
            process: [
                .exclude(3),
                .rename(
                    RenameEffect(
                        changed: [
                            NameChange(after: "HK 01", before: "🇭🇰 香港 01"), NameChange(after: "HK 02", before: "🇭🇰 香港 02"),
                            NameChange(after: "JP 01", before: "🇯🇵 日本 01"),
                        ], errors: 0)),
                .dedupe(1),
                .sort(SortEffect(moved: 2, order: .name)),
            ],
            skipped: [SubscriptionSkipped(code: .subscriptionUnsupportedType, count: 2, example: "vmess://…", params: [:], reason: .unsupportedType)], type: .remote,
            updateIntervalMs: 12 * 3_600_000, updatedMs: nowMs - 3 * 3_600_000,
            userinfo: UserInfo(
                download: 61 * gib, expire: UInt64(now.timeIntervalSince1970) + 40 * 86_400, total: 200 * gib, upload: 3 * gib))
    }

    public enum SourceCase: String, CaseIterable, Sendable { case one, refused, several }

    /// The subscriptions of the sample: as they should be, refused, or three with their own states.
    public static func sources(_ state: SourceCase, now: Date) -> [SubscriptionStatus] {
        let good = sourceStatus(now: now)
        guard state != .one else { return [good] }
        let day: UInt64 = 86_400_000, nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        var refused = good
        (refused.category, refused.code, refused.params, refused.error) = (.http, .downloadRefused, ["status": .number(401)], "HTTP 401")
        (refused.updatedMs, refused.checkedMs) = (nowMs - 5 * day, nowMs)
        guard state == .several else { return [refused] }
        var ending = good, bare = good
        (ending.name, ending.updatedMs) = ("shop", nowMs - 40 * 60_000)
        ending.userinfo = UserInfo(download: 95 << 30, expire: (nowMs + 4 * day) / 1000, total: 100 << 30)
        (bare.name, bare.userinfo) = ("office", nil)
        return [refused, ending, bare]
    }

    /// A provider's profile, for showing a managed configuration; `pending` before its first
    /// download.
    public static func managed(now: Date, pending: Bool = false) -> ManagedStatus {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        // The last check timed out; it runs on what it downloaded before.
        let failure = ManagedFailure(
            category: .timeout, code: .downloadTimeout, error: "download timed out after 30s", nextAttemptMs: nowMs + 4 * 60_000,
            params: ["timeout_ms": .number(30_000)])
        return ManagedStatus(
            checkedAtMs: pending ? nil : nowMs - 20 * 60_000, failure: pending ? nil : failure, format: pending ? nil : .clash,
            pending: pending
                ? ManagedPending(code: .managedPending, params: [:], reason: "waiting for the first download of https://example.com/profile") : nil,
            source: "https://example.com/profile", updateIntervalMs: 12 * 3_600_000, updatedAtMs: pending ? nil : nowMs - 2 * 3_600_000,
            userinfo: pending ? nil : UserInfo(download: 61 << 30, expire: nowMs / 1000 + 40 * 86_400, total: 200 << 30, upload: 3 << 30))
    }

    public static let firstProfile = FirstProfile(configText: configText, preview: importPreview, nodesOnly: false, name: "示例机场")

    public static let importPreview: ConfigImportPreview = {
        let rule: JSONValue = .object(["domain_suffix": .array([.string("example.com")]), "to": .string("Proxy")])
        return ConfigImportPreview(
            format: .clash,
            fragment: ConfigImportFragment(
                final: "Proxy",
                groups: [
                    .object(["name": .string("Proxy"), "members": .array([.string("tokyo-naive"), .string("hk-naive")])]),
                    .object([
                        "type": .string("urltest"), "name": .string("Auto"),
                        "members": .array([.string("sg-naive"), .string("us-naive")]),
                    ]),
                ],
                nodes: Array(sampleNodes[0...6]),
                ruleSets: [],
                rules: Array(repeating: rule, count: 48),
                subscriptions: []),
            name: "示例机场",
            report: ConfigImportReport(
                geoRules: [
                    ConfigImportGeoRule(
                        code: .importGeoUnavailable, location: "/rules/46",
                        params: ["kind": .string("rule"), "location": .string("/rules/46")], policy: "DIRECT",
                        reason: "the source's region cannot be matched", rule: "SRC-GEOIP,CN")
                ],
                items: [
                    ConfigImportItem(
                        code: .subscriptionUnsupportedType, kind: "node", location: "/proxies/7", name: "香港 09",
                        params: ["protocol": .string("ssr")], reason: "unsupported protocol ssr", status: .skipped),
                    ConfigImportItem(
                        code: .importUnsupported, kind: "group", location: "/proxy-groups/3", name: "流媒体",
                        params: ["kind": .string("group"), "location": .string("/proxy-groups/3")],
                        reason: "unsupported group type", status: .skipped),
                    ConfigImportItem(kind: "node", location: "/proxies/0", reason: "", status: .converted),
                ]))
    }()

    public static func diagnosis(now: Date) -> Diagnosis {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let capture = Self.capture(desired: Self.tunOnly)
        let v6 = "2606:2800:21f:cb07:6820:80da:af6b:8b2c"
        return Diagnosis(
            capture: DiagnoseStep(assumptions: [], elapsedMs: 1, elapsedUs: 1_840, result: capture),
            dns: DiagnoseStep2(
                assumptions: [], elapsedMs: 18, elapsedUs: 18_412,
                result: DiagnoseDns(
                    addresses: ["93.184.215.14", v6], origin: .route,
                    queries: [
                        DiagnoseDnsQuery(
                            addresses: ["93.184.215.14"], cache: .miss, queryType: "A", rcode: "NOERROR", server: "cloudflare",
                            servers: ["cloudflare"]),
                        DiagnoseDnsQuery(
                            addresses: [v6], cache: .hit, queryType: "AAAA", rcode: "NOERROR", server: "cloudflare", servers: ["cloudflare"]),
                    ])),
            events: DiagnoseStep5(
                assumptions: [], elapsedMs: 0, elapsedUs: 96,
                result: [
                    DiagnoseEvent(atMs: nowMs - 540_000, generation: 52, kind: .networkChanged, message: "default network interface changed", names: []),
                    DiagnoseEvent(
                        atMs: nowMs - 500_000,
                        capture: DiagnoseCaptureChange(
                            actual: CaptureActual(systemProxy: false, tun: false), desired: Self.tunOnly, mismatch: Reason(code: .captureTunIncomplete, params: ["interface": .string("utun9")])),
                        code: .captureExternalChange, generation: 52, kind: .captureChanged,
                        message: "external capture change: desired system proxy off, TUN on, actual system proxy off, TUN off", names: [], params: [:]),
                    DiagnoseEvent(
                        atMs: nowMs - 480_000, capture: DiagnoseCaptureChange(actual: CaptureActual(systemProxy: false, tun: true), desired: Self.tunOnly),
                        code: .captureChanged,
                        generation: 52, kind: .captureChanged, message: "capture changed: desired system proxy off, TUN on, actual system proxy off, TUN on", names: [], params: [:]),
                    DiagnoseEvent(
                        atMs: nowMs - 420_000, code: .outboundTimeout, generation: 52, kind: .componentError, message: "dial", names: ["us-naive"],
                        params: [:]),
                    DiagnoseEvent(
                        atMs: nowMs - 360_000, code: .groupFailure, generation: 52, kind: .groupSwitched,
                        message: "Tcp selection changed: Failure", names: ["auto", "us-naive", "sg-naive"], params: [:]),
                    DiagnoseEvent(
                        atMs: nowMs - 300_000, generation: 52, kind: .selectorChanged, message: "proxy selected tokyo-naive",
                        names: ["proxy", "tokyo-naive"]),
                    DiagnoseEvent(atMs: nowMs - 120_000, generation: 52, kind: .latencyTested, message: "86 ms", names: ["tokyo-naive"]),
                    DiagnoseEvent(
                        atMs: nowMs - 45_000, code: .dnsTimeout, domain: "tracker.example.net", generation: 52, kind: .dnsFailed,
                        message: "tracker.example.net: lookup timed out after 5s", names: [],
                        params: ["timeout_ms": .number(5_000)]),
                ]),
            generation: 52, network: .tcp,
            probe: DiagnoseStep4(
                assumptions: ["sniffing and process rules are not simulated"], elapsedMs: 412, elapsedUs: 412_306,
                result: DiagnoseProbe(
                    segments: LatencySegments(
                        connectMs: 238, connectUs: 238_517, handshakeMs: 81, handshakeUs: 81_204, requestMs: nil, resolveMs: 3,
                        resolveUs: 3_412),
                    tcpConnected: true,
                    tlsHandshake: true,
                    way: probed("tokyo-naive", dns: 22, node: 76, site: 163, processing: 81))),
            route: DiagnoseStep3(
                assumptions: ["inbound unknown"], elapsedMs: 0, elapsedUs: 214,
                result: DiagnoseRoute(chain: ["proxy", "tokyo-naive"], outbound: "tokyo-naive", rule: 1, ruleName: "example sites", trace: .null)),
            target: "www.example.com:443")
    }

    /// What one test of a site took.
    static func probed(_ outbound: String, dns: Double, node: Double, site: Double, processing: Double) -> InsightSiteOutbound {
        let parts: [(InsightLeg, Double)] = [(.dns, dns), (.node, node), (.site, site), (.processing, processing)]
        return InsightSiteOutbound(
            condition: .fine, downloadedBytes: 0, failed: 0, flows: 0, outbound: outbound,
            response: InsightMeasure(enough: true, nowMs: parts.reduce(0) { $0 + $1.1 }, samples: 1),
            segments: parts.map { InsightSegment(enough: true, leg: $0, nowMs: $1, samples: 1) }, uploadedBytes: 0)
    }

    /// Where the sample says its configuration file is, and the text it loaded from it. The
    /// screenshots write a changed copy there to show a file changed outside the app.
    /// Keep that deliberate edit separate from the test runner's file watcher.
    public static let configPath = FileManager.default.temporaryDirectory
        .appending(path: "rivulet-sample").appending(component: ProcessInfo.processInfo.processName)
        .appending(path: "config.jsonc").path
    public static let configText = "{\n  // The sample configuration\n  \"nodes\": []\n}\n"

    /// The kernel's configuration schema, read from the repository for previews and tests;
    /// empty when the app runs elsewhere.
    static let schema: JSONValue = {
        #if RIVULET_DISTRIBUTION
        return .null
        #else
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appending(path: "crates/config/schema/config.json")
        guard let data = try? Data(contentsOf: url) else { return .null }
        return (try? JSONDecoder().decode(JSONValue.self, from: data)) ?? .null
        #endif
    }()

    /// A capture state: `actual` nil when it could not be read. A system proxy that is not
    /// Rivulet's was changed outside it.
    /// TUN alone, as the sample starts.
    public static let tunOnly = CaptureSettings(tun: true)

    /// A `capture.get` answer: as asked for unless `actual` says otherwise.
    public static func capture(desired: CaptureSettings, actual: CaptureActual? = nil) -> CaptureStatus {
        let actual = actual ?? CaptureActual(systemProxy: desired.systemProxy, tun: desired.tun)
        let on = actual.systemProxy == true
        let proxy = SystemProxyStatus(
            autoDiscovery: false, http: ProxyEndpoint(enabled: on, host: "127.0.0.1", port: 7488),
            https: ProxyEndpoint(enabled: on, host: "127.0.0.1", port: 7488), owned: on,
            pacEnabled: false, services: [CaptureNetworkService(id: "sample", name: "Wi-Fi")],
            socks: ProxyEndpoint(enabled: on, host: "127.0.0.1", port: 7488))
        let routes = ["0.0.0.0/1", "128.0.0.0/1"]
        let up = actual.tun == true
        let tun: CaptureTunStatus? =
            up || desired.tun
            ? CaptureTunStatus(
                interface: "utun9", interfacePresent: up, routesMissing: up ? [] : routes, routesPresent: up ? routes : [])
            : nil
        let (code, reason): (ReasonCode?, String?) =
            actual.systemProxy == desired.systemProxy && actual.tun == desired.tun ? (nil, nil)
            : actual.systemProxy == nil ? (.captureProxyReadFailed, "system proxy settings could not be read")
            : actual.tun != desired.tun ? (.captureTunIncomplete, "TUN interface utun9 or its routes are missing")
            : (.captureProxyMismatch, "the system proxy no longer points to mixed-in")
        return CaptureStatus(
            actual: actual, code: code, desired: desired, deviceName: "mac", params: code == .captureTunIncomplete ? ["interface": .string("utun9")] : [:],
            platformControlled: false, reason: reason, systemProxy: proxy, tun: tun)
    }

    static func responses(now: Date) -> [String: any Sendable] {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        /// `ms` is the unified latency; the new connection took about three round trips.
        /// Microseconds as the kernel reports them; `us: false` for a result recorded before
        /// it did.
        func latency(_ tag: String, _ ms: UInt64?, error: LatencyErrorKind? = nil, us: Bool = true) -> LatencyResult {
            let extra: UInt64 = 372
            let micro = { (v: UInt64) in us ? v * 1000 + extra : nil }
            return LatencyResult(
                coldMs: ms.map { 3 * $0 + 4 }, coldUs: ms.flatMap { micro(3 * $0 + 4) },
                error: error.map {
                    $0 == .timeout
                        ? LatencyError(
                            code: .latencyTimeout, kind: $0, message: "connect timed out after 5s",
                            params: ["stage": .string("connect"), "timeout_ms": .number(5_000)])
                        : LatencyError(kind: $0, message: "sample")
                }, outbound: tag,
                segments: ms.map {
                    LatencySegments(
                        connectMs: 2 * $0, connectUs: micro(2 * $0), handshakeMs: 0, handshakeUs: us ? 0 : nil, requestMs: $0,
                        requestUs: micro($0), resolveMs: 4, resolveUs: micro(4))
                },
                status: ms == nil ? nil : 204, testedAtMs: nowMs - 120_000, unifiedMs: ms, unifiedUs: ms.flatMap(micro),
                url: "http://www.gstatic.com/generate_204")
        }
        func manual(_ members: [String]) -> GroupStatus {
            GroupStatus(inUse: true, kind: .selector, manual: true, members: members, tcp: members[0])
        }
        let state = RuntimeState(
            components: [ComponentStatus(kind: "endpoint", name: "wg", status: "unavailable")],
            groups: [
                "proxy": manual(["tokyo-naive", "tokyo-snell6", "hk-naive", "sg-naive", "us-naive"]),
                "udp": manual(["tokyo-snell6", "direct"]),
                "airport": manual(Self.sourceNodes),
            ],
            latency: [
                "tokyo-naive": latency("tokyo-naive", 86), "tokyo-snell6": latency("tokyo-snell6", 71),
                "hk-naive": latency("hk-naive", 284), "sg-naive": latency("sg-naive", 312, us: false),
                "us-naive": latency("us-naive", nil, error: .timeout), "direct": latency("direct", 4),
            ],
            mode: "rule",
            selectors: ["proxy": "tokyo-naive", "udp": "tokyo-snell6", "airport": Self.sourceNodes[0]],
            subscriptions: ["airport": Self.sourceNodes.map { SubscriptionNode(name: $0, protocol: "trojan") }])
        let fileRules: [JSONValue] = [
            .object(["name": .string("global mode"), "mode": .string("global"), "to": .string("proxy")]),
            .object(["name": .string("example sites"), "domain_suffix": .array([.string("example.com")]), "to": .string("proxy")]),
            .object(["name": .string("private addresses"), "ip_is_private": .bool(true), "to": .string("direct")]),
            .object(["name": .string("ads"), "rule_set": .array([.string("ads")]), "action": .string("reject")]),
            .object(["name": .string("cn sites"), "rule_set": .array([.string("cn")]), "to": .string("direct")]),
            .object(["name": .string("udp"), "network": .array([.string("udp")]), "not": .object(["port": .number(53)]), "to": .string("udp")]),
            .object(["name": .string("direct mode"), "mode": .array([.string("direct")]), "to": .string("direct")]),
            .object(["domain_keyword": .array([.string("tracker")]), "action": .string("reject"), "method": .string("drop"), "disabled": .bool(true)]),
            .object(["name": .string("old example"), "domain": .array([.string("www.example.com")]), "to": .string("direct")]),
        ]
        let config: JSONValue = .object([
            "nodes": .array(Self.sampleNodes),
            "groups": .array(Self.sampleGroups),
            "subscriptions": .array([Self.sampleSource]),
            "endpoints": .array([
                .object(["name": .string("ts"), "type": .string("tailscale"), "accept_routes": .bool(true)]),
                .object([
                    "name": .string("wg"), "type": .string("wireguard"),
                    "peers": .array([
                        .object([
                            "address": .string("wg.example.com"), "port": .number(51820),
                            "public_key": .string(Self.wireGuardPeers[0]),
                            "allowed_ips": .array([.string("10.8.0.0/24")]), "persistent_keepalive_interval": .string("25s"),
                        ]),
                        .object([
                            "public_key": .string(Self.wireGuardPeers[1]),
                            "allowed_ips": .array([.string("10.8.0.7/32"), .string("192.168.50.0/24")]),
                        ]),
                    ]),
                ]),
            ]),
            "rules": .array(fileRules),
            "final": .string("proxy"),
            "rule_sets": .array(["ads", "cn"].map { name in
                .object([
                    "name": .string(name), "type": .string("remote"), "format": .string("binary"),
                    "url": .string(ruleSetAddress(name)), "update_interval": .string("24h"),
                ])
            }),
        ])
        // The temporary rule an overlay appended, in effect but not in the file.
        let temporaryRule: JSONValue = .object([
            "name": .string("example.org 临时直连"), "domain": .array([.string("example.org")]), "to": .string("direct"),
        ])
        var effective = config
        if case .object(var top) = effective {
            top["rules"] = .array(fileRules + [temporaryRule])
            effective = .object(top)
        }
        let overlay = Overlay(
            actor: "macOS App", createdAtMs: nowMs - 8 * 60_000, expiresAtMs: nowMs + 52 * 60_000, id: 3,
            note: "example.org 临时直连",
            ops: .array([.object(["op": .string("insert_rule"), "section": .string("rules"), "value": temporaryRule])]))
        func hit(_ i: Int, _ name: String?, _ n: UInt64, _ ago: UInt64?) -> RuleHit {
            RuleHit(hits: n, index: UInt64(i), lastHitMs: ago.map { nowMs - $0 }, name: name)
        }
        let hits = RouteHits(
            final: HitCount(hits: 4_812, lastHitMs: nowMs - 3_000),
            rules: [
                hit(0, "global mode", 0, nil), hit(1, "example sites", 1_204, 2_000), hit(2, "private addresses", 386, 40_000),
                hit(3, "ads", 2_917, 9_000), hit(4, "cn sites", 9_532, 1_000), hit(5, "udp", 611, 15_000),
                hit(6, "direct mode", 0, nil), hit(7, nil, 0, nil), hit(8, "old example", 0, nil),
                hit(9, "example.org 临时直连", 12, 300_000),
            ])
        let findings = [
            RuleFinding(
                level: .warning, message: "rule 8 (old example) can never match: rule 1 (example sites) matches everything it does",
                name: "old example", policy: "route", rule: 8, shadowedBy: 1, shadowedByName: "example sites")
        ]
        let preview = Preview(
            affectedFlows: 0, baseGeneration: 52,
            diff: Plan(affected: [], components: [], dnsRulesChanged: false, dnsSettingsChanged: false, routeRulesChanged: false, routeSettingsChanged: false),
            findings: findings)
        let ruleSets = Self.ruleSets(now: now, failing: false)
        let match = RuleSetMatch(
            matches: [RuleSetHit(entry: 0, field: "domain_suffix", name: "cn", otherConditions: false, value: "example.com")],
            target: "www.example.com")
        let info = DaemonInfo(
            features: ["tun", "tailscale"], generation: 52, overlays: OverlaySummary(count: 1, nextExpiryMs: nowMs + 52 * 60_000),
            startedAtMs: nowMs - 5 * 3_600_000 - 12 * 60_000, version: "0.0.0")
        let devices: [(String, String, String)] = [
            ("macbook", "macOS", "15.2"), ("iphone", "iOS", "18.2"), ("nas", "linux", "6.8.0"), ("tokyo-vps", "linux", "6.1.0"),
            ("office-pc", "windows", "11"), ("ipad", "iOS", "18.1"), ("pixel", "android", "15"), ("raspberrypi", "linux", "6.6.51"),
            ("old-mac", "macOS", "13.6"), ("apple-tv", "tvOS", "18.2"),
        ]
        let latencies: [Double] = [3.2, 41.6, 0.4, 38.9, 12.7, 182.4, 164.0]
        var peers: [TailscalePeer] = []
        for (i, d) in devices.enumerated() {
            let online = i < 7
            let relayed = i >= 5 && online
            let tags: [String] = i == 2 || i == 3 ? ["tag:server"] : []
            let path: TailscalePath = i < 5 ? .direct : i < 7 ? .relay : .idle
            let handshake: UInt64? = online ? nowMs - UInt64(i + 1) * 23_000 : nil
            let seen: UInt64? = online ? nil : nowMs - UInt64(i) * 3_600_000
            let rx: UInt64? = online ? UInt64(i + 1) * 3_200_000 : nil
            let tx: UInt64? = online ? UInt64(i + 1) * 900_000 : nil
            let inUse: Bool? = i == 3 ? true : i == 4 ? false : nil
            var peer = TailscalePeer(
                addresses: ["100.64.0.\(i + 2)", "fd7a:115c:a1e0::\(i + 2)"], exitNode: i == 3 || i == 4, hostname: d.0, id: "n\(i)",
                name: "\(d.0).example.ts.net", os: d.1, path: path, subnetsAccepted: i == 2)
            peer.directAddress = online && i < 5 ? "203.0.113.\(i + 20):41641" : nil
            peer.exitNodeInUse = inUse
            peer.lastHandshakeMs = handshake
            peer.lastSeenMs = seen
            peer.latencyMs = online ? latencies[i] : nil
            peer.online = online
            peer.osVersion = d.2
            peer.postQuantum = online ? i != 4 : nil
            peer.relay = relayed ? "tok" : nil
            peer.relayName = relayed ? "Tokyo" : nil
            peer.rxBytes = rx
            peer.txBytes = tx
            peer.subnets = i == 2 ? ["192.168.1.0/24"] : []
            peer.taildropTarget = i < 4 ? true : nil
            peer.tags = tags
            peer.version = "1.78.\(i % 3)-t3f2c9d1e4"
            peers.append(peer)
        }
        // tokyo-vps chosen in the app over the configuration's office-pc.
        let ts = TailscaleStatus(
            configuredExitNode: "office-pc",
            exitNode: TailscaleExitNode(
                allowLanAccess: true, chosen: true, peer: "tokyo-vps.example.ts.net", selector: "tokyo-vps.example.ts.net", usable: true),
            magicDnsSuffix: "example.ts.net",
            name: "ts", node: TailscaleNode(addresses: ["100.64.0.1"], hostname: "mac", name: "mac.example.ts.net"), peers: peers,
            portMapping: TailscalePortMapping(externalAddress: "203.0.113.5:41641", natPmp: true, pcp: false, protocol: "nat-pmp", upnp: false),
            state: .running, taildrop: TaildropStatus(enabled: true, toDirectory: false, waiting: 0))

        // A minute of seconds, an hour of minutes and today's quarter hours, like the mockup.
        // Busy and quiet stretches of about a period, with the odd page or picture in a burst.
        func wave(_ i: Int, _ base: Double, _ amp: Double, _ period: Double) -> UInt64 {
            func chance(_ n: Int, _ salt: Double) -> Double {
                let x = sin(Double(n) * 12.9898 + salt * 78.233) * 43758.5453
                return x - x.rounded(.down)
            }
            let at = Double(i) / period, n = Int(at), t = at - Double(n)
            let stretch = chance(n, period) * (1 - t) + chance(n + 1, period) * t
            let burst = pow(chance(i, period + 1), 5)
            return UInt64(max(0, base * 0.4 + amp * min(1, stretch * (0.45 + 0.4 * chance(i, period + 2)) + 0.6 * burst)))
        }
        let second: UInt64 = 1000
        let s0 = nowMs / second * second
        var seconds: [TrafficPoint] = []
        for i in 0..<60 {
            let t = s0 - UInt64(59 - i) * second
            let boost: Double = i > 48 ? 1.6e6 : 0
            seconds.append(
                TrafficPoint(
                    downloadedBytes: wave(i, 1.4e6 + boost, 3.0e6, 6), intervalMs: 1000, timeMs: t,
                    uploadedBytes: wave(i, 6e4, 1.6e5, 5)))
        }
        seconds[59].downloadedBytes = 4_210_000
        seconds[59].uploadedBytes = 100_000
        // The fastest second, which the running minute and quarter hour have seen.
        let fastDown = seconds.map(\.downloadedBytes).max() ?? 0
        let fastUp = seconds.map(\.uploadedBytes).max() ?? 0
        let m0 = nowMs / 60_000 * 60_000
        // As the kernel reports them: the running interval has the bytes and the time so far.
        let ran = max(1000, nowMs - m0)
        var minutes: [TrafficPoint] = []
        for i in 0..<60 {
            let running = i == 59
            let share = running ? Double(ran) / 60_000 : 1
            let down = UInt64(Double(wave(i, 80e6, 160e6, 9)) * share)
            let up = UInt64(Double(wave(i, 4e6, 9e6, 7)) * share)
            // Each point's fastest second, a burst well over the average.
            minutes.append(
                TrafficPoint(
                    downloadedBytes: down, intervalMs: running ? ran : 60_000,
                    outbounds: [
                        "tokyo-naive": TrafficBytes(downloadedBytes: down - down / 20, uploadedBytes: up - up / 4),
                        "direct": TrafficBytes(downloadedBytes: down / 20, uploadedBytes: up / 4),
                    ], partial: running,
                    peakDownloadRate: running ? fastDown : wave(i, 80e6, 160e6, 9) / 60 * UInt64(2 + i % 3),
                    peakUploadRate: running ? fastUp : wave(i, 4e6, 9e6, 7) / 60 * 2,
                    timeMs: m0 - UInt64(59 - i) * 60_000, uploadedBytes: up))
        }
        let midnight = Traffic.localMidnight(now)
        var quarters: [TrafficPoint] = []
        var q = midnight
        var i = 0
        while q <= nowMs {
            let running = q + 900_000 > nowMs
            let busy = ((i / 4) >= 8 ? 1.0 : 0.15) * (running ? Double(max(1000, nowMs - q)) / 900_000 : 1)
            let down = UInt64(Double(wave(i, 0.4e9, 0.9e9, 5)) * busy)
            let up = UInt64(Double(wave(i, 2e7, 6e7, 4)) * busy)
            // Most of it through the nodes, a little direct.
            let split = [("tokyo-naive", 0.78), ("tokyo-snell6", 0.1), ("hk-naive", 0.06), ("direct", 0.06)]
            let outbounds = Dictionary(uniqueKeysWithValues: split.map {
                ($0.0, TrafficBytes(downloadedBytes: UInt64(Double(down) * $0.1), uploadedBytes: UInt64(Double(up) * $0.1)))
            })
            quarters.append(
                TrafficPoint(
                    downloadedBytes: down, intervalMs: running ? max(1000, nowMs - q) : 900_000, outbounds: outbounds,
                    partial: running, peakDownloadRate: running ? fastDown : down / 900 * 6, peakUploadRate: running ? fastUp : up / 900 * 4, timeMs: q, uploadedBytes: up))
            q += 900_000
            i += 1
        }
        let stats = Stats(
            activeFlows: 31, downloadedBytes: 18_400_000_000,
            outbounds: [
                OutboundStats(activeFlows: 18, downloadedBytes: 12_900_000_000, name: "tokyo-naive", uploadedBytes: 820_000_000),
                OutboundStats(activeFlows: 9, downloadedBytes: 3_100_000_000, name: "direct", uploadedBytes: 260_000_000),
                OutboundStats(activeFlows: 3, downloadedBytes: 1_700_000_000, name: "tokyo-snell6", uploadedBytes: 140_000_000),
                OutboundStats(activeFlows: 1, downloadedBytes: 700_000_000, name: "hk-naive", uploadedBytes: 50_000_000),
            ],
            residentBytes: 38_200_000, uploadedBytes: 1_270_000_000)
        func changes(_ names: [(String, HistoryVerb)] = [], rules: Bool = false) -> HistoryChanges {
            HistoryChanges(
                controlChanged: false, dnsRulesChanged: false, dnsSettingsChanged: false,
                items: names.map { HistoryChange(change: $0.1, count: 1, kind: $0.0 == "proxy" ? .group : .node, names: [$0.0]) },
                latencyTestChanged: false, routeRulesChanged: rules, routeSettingsChanged: false, rulesMoved: false, subscriptionsChanged: false)
        }
        let history = [
            HistoryEntry(
                appliedAtMs: nowMs - 2 * 86_400_000, changes: changes([("tokyo-naive", .added), ("proxy", .added)], rules: true),
                generation: 48, source: .startup),
            HistoryEntry(
                actor: "macOS App", appliedAtMs: nowMs - 30 * 3_600_000, changes: changes([("hk-ss", .added), ("proxy", .modified)]),
                generation: 49, source: .write),
            HistoryEntry(
                actor: NSUserName(), appliedAtMs: nowMs - 6 * 3_600_000, changes: changes(rules: true),
                generation: 50, source: .apply),
            HistoryEntry(
                appliedAtMs: nowMs - 5 * 3_600_000 - 12 * 60_000, changes: changes(),
                generation: 51, source: .startup),
            HistoryEntry(
                actor: "macOS App", appliedAtMs: nowMs - 21 * 60_000, changes: changes([("tokyo-naive", .modified)]),
                generation: 52, source: .write),
        ].map { entry in
            var entry = entry
            entry.profile = "日常"
            return entry
        }

        // Connections: a few named, sniffed and plain-address flows through the groups.
        let sites: [(String?, String, String, String, UInt64, UInt64)] = [
            ("www.example.com", "203.0.113.10:443", "tokyo-naive", "rule 3 (example sites)", 2_400_000, 48_000),
            ("api.example.net", "203.0.113.24:443", "tokyo-naive", "rule 3 (example sites)", 310_000, 22_000),
            ("cdn.example.org", "198.51.100.7:443", "tokyo-naive", "final", 1_250_000, 9_000),
            (nil, "192.0.2.53:53", "direct", "rule 2 (private addresses)", 0, 0),
            ("video.example.com", "203.0.113.80:443", "tokyo-naive", "rule 3 (example sites)", 0, 0),
            ("mail.example.org", "198.51.100.25:993", "direct", "final", 1_200, 300),
            ("git.example.net", "203.0.113.40:22", "tokyo-naive", "final", 0, 0),
            ("time.example.com", "198.51.100.123:123", "tokyo-snell6", "rule 4 (udp)", 0, 0),
        ]
        var flows: [Flow] = []
        for (i, site) in sites.enumerated() {
            let viaGroup = site.2 != "direct"
            flows.append(
                Flow(
                    destination: site.1, domain: site.0, domainSource: site.0 == nil ? nil : (i == 2 ? .sniff : .request),
                    downloadRate: site.4, downloadedBytes: site.4 * 37 + 120_000, generation: 52, id: UInt64(100 + i),
                    inbound: "mixed-in", network: site.1.hasSuffix(":123") || site.1.hasSuffix(":53") ? .udp : .tcp, networkId: "n-home",
                    route: RouteSummary(
                        outbound: site.2, reason: site.3,
                        selectors: viaGroup ? [SelectorChoice(group: site.1.hasSuffix(":123") ? "udp" : "proxy", member: site.2)] : []),
                    source: "127.0.0.1:\(51000 + i)", startedMs: nowMs - UInt64(i + 1) * 47_000, uploadRate: site.5,
                    uploadedBytes: site.5 * 23 + 8_000))
        }
        // Ended and refused ones, for the other two scopes.
        let ended: [Flow] = [
            ("news.example.com", "203.0.113.61:443", "tokyo-naive", "rule 3 (example sites)", FlowEndReason.completed, nil as String?),
            ("cdn.example.org", "198.51.100.7:443", "tokyo-naive", "final", .idleTimeout, nil),
            ("api.example.net", "203.0.113.24:443", "hk-naive", "rule 3 (example sites)", .error, "remote download: connection reset"),
            ("192.0.2.53", "192.0.2.53:53", "direct", "rule 2 (private addresses)", .completed, nil),
        ].enumerated().map { i, e in
            Flow(
                destination: e.1, domain: e.0 == e.1.split(separator: ":").first.map(String.init) ? nil : e.0,
                domainSource: .request, downloadedBytes: UInt64(4_800_000 / (i + 1)),
                end: FlowEndInfo(code: Self.endCode(e.4), error: e.5, params: Self.endParams(e.4), reason: e.4),
                endedMs: nowMs - UInt64(i + 1) * 15_000, generation: 52, id: UInt64(200 + i), inbound: "mixed-in",
                network: e.1.hasSuffix(":53") ? .udp : .tcp, route: RouteSummary(outbound: e.2, reason: e.3, selectors: []),
                source: "127.0.0.1:\(52000 + i)", startedMs: nowMs - UInt64(i + 2) * 180_000, state: .closed,
                uploadedBytes: UInt64(62_000 / (i + 1)))
        }
        let rejected: [Flow] = [
            ("ads.example.com", "203.0.113.90:443", RejectCause.rule, RejectMethod.default, "rule 4 (ads)"),
            ("tracker.example.net", "203.0.113.91:443", .rule, .drop, "rule 8"),
            ("ads.example.com", "203.0.113.90:80", .rule, .default, "rule 4 (ads)"),
        ].enumerated().map { i, r in
            Flow(
                destination: r.1, domain: r.0, domainSource: .request, endedMs: nowMs - UInt64(i + 1) * 30_000, generation: 52,
                id: UInt64(300 + i), inbound: "mixed-in", network: .tcp,
                rejection: FlowRefusal(
                    cause: r.2, code: .routeRuleRejected, method: r.3,
                    params: ["rule": .number(r.4 == "rule 8" ? 7 : 3), "rule_name": r.4 == "rule 8" ? .null : .string("ads")], reason: r.4),
                route: RouteSummary(outbound: "", reason: r.4, selectors: []), source: "127.0.0.1:\(53000 + i)",
                startedMs: nowMs - UInt64(i + 1) * 30_000, state: .rejected)
        }
        let explanation: JSONValue = .object([
            "destination": .string("www.example.com:443"), "mode": .string("rule"), "network": .string("tcp"),
            "route": .object(["outbound": .string("tokyo-naive"), "chain": .array([.string("proxy"), .string("tokyo-naive")])]),
            "trace": .object([
                "decision": .object(["rule": .number(1), "action": .object(["route": .string("proxy")])]),
                "events": .array([
                    .object(["event": .string("rule"), "rule": .number(0), "result": .string("missed"), "reason": .string("mode")]),
                    .object(["event": .string("rule"), "rule": .number(1), "result": .string("matched"), "name": .string("example sites")]),
                ]),
            ]),
        ])
        // The kernel's own lines: last night's, then today's, minutes before now.
        let today = UInt64(Calendar.current.startOfDay(for: now).timeIntervalSince1970 * 1000)
        // Each with the event the kernel logs it with, as it sends it; one line without.
        let aggregate = #"{"key":{"network":"n-home","kind":"domain"},"states":["slower"],"since_ms":0,"flows":20,"failure_rate":0,"reference":"cell"}"#
        let insight = #"{"network":"n-home","since_ms":0,"window_start_ms":0,"evidence":[\#(aggregate),\#(aggregate),\#(aggregate)],"states":["slower"],"cause":{"kind":"outbound","outbound":"tokyo-naive"},"slower_stages":["connect","node_rtt"]}"#
        let adsFailed = #"{"name":"ads","category":"connect","error":"connection refused","fallback":"cached"}"#
        let messages: [(LogLevel, String, Int, String?, String?)] = [
            (.info, "rivulet 0.9.0 started: generation 51, config /etc/rivulet/config.json, control socket /var/run/rivulet.sock", -95,
             "lifecycle", #"{"kind":"started","build":"0.9.0","generation":51,"config":"/etc/rivulet/config.json","control_socket":"/var/run/rivulet.sock"}"#),
            (.info, "configuration generation 51 applied", -95, "config_applied", #"{"generation":51,"source":"startup"}"#),
            (.info, "selector proxy selects tokyo-naive", -80, "selector_changed", #"{"group":"proxy","member":"tokyo-naive"}"#),
            (.info, "system resumed after sleeping 31620.0 s (noticed by the power notification)", 52,
             "system_resumed", #"{"slept_ms":31620000,"detected_by":"notification"}"#),
            (.info, "network wifi 家里 (interface), was offline", 51,
             "network_changed", #"{"change":"interface","network":{"id":"n-home","kind":"wifi","name":"家里","wifi_name":"home-5g"}}"#),
            (.warn, "rule set 'ads' not updated (connect: connection refused); keeping the cached version, retrying later", 50, "rule_set_failed", adsFailed),
            (.info, "configuration generation 52 applied by macOS App", 46, "config_applied", #"{"generation":52,"actor":"macOS App","source":"write"}"#),
            (.info, "mode changed from global to rule by macOS App", 46, "mode_changed", #"{"mode":"rule","previous":"global","actor":"macOS App"}"#),
            (.info, "rule set cn updated", 44, "rule_set_updated", #""cn""#),
            (.info, "inferred: slower on network n-home (3 aggregates), likely the outbound 'tokyo-naive'; slower: connect, node_rtt", 41,
             "insight_finding_started", insight),
            (.error, "us-naive: www.example.com:443: timeout", 38, "component_error", #"{"name":"us-naive","category":"timeout","message":"timeout","target":"www.example.com:443"}"#),
            (.error, "us-naive: api.example.com:443: timeout", 37, "component_error", #"{"name":"us-naive","category":"timeout","message":"timeout","target":"api.example.com:443"}"#),
            (.error, "us-naive: cdn.example.com:443: timeout", 37, "component_error", #"{"name":"us-naive","category":"timeout","message":"timeout","target":"cdn.example.com:443"}"#),
            (.error, "us-naive: www.example.com:443: timeout", 36, "component_error", #"{"name":"us-naive","category":"timeout","message":"timeout","target":"www.example.com:443"}"#),
            (.warn, "latency test of us-naive failed: timed out (https://www.gstatic.com/generate_204)", 35,
             "latency_tested", #"{"outbound":"us-naive","url":"https://www.gstatic.com/generate_204","tested_at_ms":0,"error":{"kind":"timeout","message":"timed out"}}"#),
            (.info, "group 'auto' switched Tcp from sg-naive to hk-naive (Failure)", 34,
             "group_switched", #"{"group":"auto","network":"tcp","previous":"sg-naive","member":"hk-naive","reason":"failure"}"#),
            (.info, "tailscale endpoint 'ts': received file 'IMG_2041.HEIC' (2483120 bytes) from iphone-air", 30,
             "taildrop_received", #"{"name":"ts","filename":"IMG_2041.HEIC","size":2483120,"from":"iphone-air"}"#),
            (.info, "temporary modification 3 by macOS App added", 27, "overlay_added", #"{"id":3,"actor":"macOS App","created_at_ms":0,"ops":[]}"#),
            (.warn, "subscription 'airport' could not update (HTTP 503); retrying later", 22,
             "subscription_failed", #"{"name":"airport","category":"status","error":"HTTP 503","fallback":"cached"}"#),
            (.info, "inferred: failing more on network n-home (2 aggregates), likely the service YouTube; failing in: confirm", 18,
             "insight_finding_started", #"{"network":"n-home","since_ms":0,"window_start_ms":0,"evidence":[\#(aggregate),\#(aggregate)],"states":["failing_more"],"cause":{"kind":"service","service":"youtube.com"},"failure_stages":["confirm"]}"#),
            (.warn, "control: HTTP port 9090: address in use; keeping the current certificate", 15, nil, nil),
            (.info, "selector proxy selects hk-naive", 12, "selector_changed", #"{"group":"proxy","member":"hk-naive"}"#),
            (.info, "latency of tokyo-naive: 76 ms, new connection 180 ms (https://www.gstatic.com/generate_204)", 9,
             "latency_tested", #"{"outbound":"tokyo-naive","url":"https://www.gstatic.com/generate_204","tested_at_ms":0,"unified_ms":76,"cold_ms":180}"#),
            (.info, "no longer inferred (recovered): slower on network n-home (3 aggregates), likely the outbound 'tokyo-naive'; slower: connect, node_rtt", 6,
             "insight_finding_ended", insight.replacingOccurrences(of: #""states""#, with: #""ended":"recovered","states""#)),
            (.warn, "rule set 'ads' not updated (connect: connection refused); keeping the cached version, retrying later", 3, "rule_set_failed", adsFailed),
            (.warn, "rule set 'ads' not updated (connect: connection refused); keeping the cached version, retrying later", 1, "rule_set_failed", adsFailed),
        ]
        let logs = LogList(
            capacity: 1000,
            entries: messages.enumerated().map { i, m in
                // Negative minutes count back from midnight; today's stay after it.
                let at = m.2 < 0 ? today - UInt64(-m.2) * 60_000 : max(today + 60_000, nowMs - UInt64(m.2) * 60_000)
                let event = m.3.map { kind in
                    try! JSONDecoder().decode(Event.self, from: Data(#"{"kind":"\#(kind)","data":\#(m.4!)}"#.utf8))
                }
                return LogEntry(event: event, level: m.0, message: m.1, seq: UInt64(i + 1), timeMs: at + UInt64(i))
            }, level: .info)
        return [
            Methods.daemonInfo.name: info,
            Methods.stateGet.name: state,
            Methods.attentionList.name: Self.attention(now: now),
            Methods.captureGet.name: Self.capture(desired: Self.tunOnly),
            Methods.configGet.name: ConfigView(
                config: effective, file: FileLayer(config: config, fromFile: true, path: Self.configPath, profile: "日常", text: Self.configText),
                generation: 52, overlays: [overlay]),
            Methods.routeHits.name: hits,
            Methods.configSchema.name: Self.schema,
            Methods.linkStatus.name: links(now: now),
            Methods.profileList.name: [
                ProfileInfo(current: true, modifiedAtMs: nowMs - 3_600_000, name: "日常"),
                ProfileInfo(current: false, modifiedAtMs: nowMs - 86_400_000, name: "机场A", source: "https://sub.example.com/clash", updatedAtMs: nowMs - 7_200_000),
                ProfileInfo(current: false, modifiedAtMs: nowMs - 5 * 86_400_000, name: "测试"),
            ],
            Methods.routePreview.name: RoutePreview(
                baseGeneration: 52,
                changed: [
                    RouteChange(
                        after: RouteOutcome(name: "example sites", outbound: "proxy", rule: 1),
                        before: RouteOutcome(name: "cn sites", outbound: "direct", rule: 4), destination: "203.0.113.10:443",
                        domain: "www.example.com", flow: 100, network: .tcp, scope: .active),
                    RouteChange(
                        after: RouteOutcome(name: "example sites", outbound: "proxy", rule: 1),
                        before: RouteOutcome(name: "private addresses", outbound: "direct", rule: 2), destination: "203.0.113.24:443", domain: "api.example.com",
                        flow: 101, network: .tcp, scope: .closed),
                ], flows: 412),
            Methods.configWrite.name: Version(generation: 53),
            Methods.deviceGet.name: Self.device,
            Methods.deviceSet.name: Version(generation: 53),
            Methods.configApply.name: Version(generation: 53),
            Methods.daemonUpgrade.name: UpgradeResult(
                drainTimeoutS: 600, drainingFlows: 3, elapsedMs: 1_840, newBuild: "0.0.0+new", newPid: 4242, oldBuild: "0.0.0",
                oldPid: 4100, tunFlows: 2),
            Methods.configRollback.name: Version(generation: 53),
            Methods.overlayAdd.name: OverlayAdded(generation: 53, id: 4),
            Methods.overlayRemove.name: Version(generation: 53),
            Methods.configPlan.name: preview,
            Methods.ruleSetMatch.name: match,
            Methods.tailscaleStatus.name: [ts],
            Methods.tailscaleSetExitNode.name: ts,
            Methods.tailscalePing.name: TailscalePingResult(
                directAddress: "203.0.113.23:41641", ip: "100.64.0.5", latencyMs: 37.8, peer: "tokyo-vps.example.ts.net"),
            Methods.tailscaleFileList.name: [TaildropFile](),
            Methods.ruleSetList.name: ruleSets,
            Methods.statsGet.name: stats,
            Methods.configHistory.name: history,
            Methods.overlayList.name: [overlay],
            Methods.outboundsTest.name: [LatencyResult](),
            Methods.flowsList.name: FlowList(flows: flows, total: UInt64(flows.count)),
            "flows.list.closed": FlowList(flows: ended, total: UInt64(ended.count)),
            "flows.list.rejected": FlowList(flows: rejected, total: UInt64(rejected.count)),
            Methods.routeExplain.name: explanation,
            Methods.logsRead.name: logs,
            Methods.subscriptionList.name: [Self.sourceStatus(now: now)],
            Methods.subscriptionUpdate.name: Self.sourceStatus(now: now),
            Methods.subscriptionParse.name: SubscriptionImport(
                nodes: Array(Self.sampleNodes[0...3]), skipped: [Skip(example: "vmess://…", index: 5, reason: .unsupportedType)]),
            Methods.diagnoseRun.name: Self.diagnosis(now: now),
            Methods.configImport.name: Self.importPreview,
            Methods.configTakeover.name: Version(generation: 53),
            Methods.configHandBack.name: Version(generation: 53),
            Methods.managedUpdate.name: Self.managed(now: now),
            "traffic.history.second": TrafficHistory(points: seconds, resolution: .second),
            "traffic.history.minute": TrafficHistory(points: minutes, resolution: .minute),
            "traffic.history.quarter_hour": TrafficHistory(points: quarters, resolution: .quarterHour),
        ]
    }
}

extension KernelStore {
    /// Fills "最近" with the mockup's lines, for screenshots.
    public func addSampleRecent(now: Date = Date()) {
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        recent = [
            RecentItem(id: -1, tone: .temporary, text: "临时修改：example.com 临时直连", actor: "你", timeMs: nowMs - 8 * 60_000),
            RecentItem(id: -2, tone: .config, text: "配置已应用：新增节点 tokyo-naive-2", actor: "App", timeMs: nowMs - 21 * 60_000),
            RecentItem(id: -3, tone: .quiet, text: "规则集 geosite-cn 已更新", actor: "自动", timeMs: nowMs - 3 * 3_600_000),
        ]
    }
}

#if os(macOS)
/// A service registry that only pretends, for screenshots.
@MainActor
public final class PreviewDaemonRegistry: DaemonRegistry {
    public var status: DaemonStatus

    public init(status: DaemonStatus) {
        self.status = status
    }

    public func register() throws { status = .enabled }
    public func unregister() async throws { status = .notRegistered }
    public func openApprovalSettings() {}
}

/// An administrator prompt that refuses, for screenshots.
@MainActor
public struct PreviewAdmin: AdminRunner {
    let message: String
    public init(failing message: String = "preview") { self.message = message }
    public func run(_ command: String, to purpose: String) -> Result<Void, ServiceError> { .failure(ServiceError(message)) }

    /// What `rivulet service install --json` prints when the running kernel cannot hand
    /// over to the new one.
    public static let handoverFailure = #"""
        {"error":{"code":-32603,"message":"the upgrade failed and the service goes on unchanged: the new executable (0.0.0+b) uses handover version 2, this one (0.0.0+a) version 1: they cannot hand over to each other; restart instead; the new program is installed at /usr/local/libexec/rivulet and runs from the next restart (`rivulet service install --restart` restarts now)","reason_code":"service.handover_incompatible","params":{"running":"0.0.0+a","new":"0.0.0+b","running_handover_version":1,"new_handover_version":2}}}
        """#
}
#endif
