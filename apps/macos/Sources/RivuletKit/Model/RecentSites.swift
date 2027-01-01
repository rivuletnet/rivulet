import Foundation
import Observation
import RivuletControl

/// The sites a browser has lately been connected to and where each goes now, for the menu
/// bar: read when it opens and when the configuration changes, never while it is closed.
@MainActor @Observable
public final class RecentSites {
    public struct Site: Identifiable, Equatable, Sendable {
        /// The registrable domain, or the host the kernel has none for.
        public let name: String
        /// The newest of its connections, which stands for it in the rules.
        let row: FlowRow
        /// Where its rule sends it: a group, or an outbound itself.
        public internal(set) var target: String
        public var id: String { name }
        /// What it calls itself, else its domain.
        public var title: String {
            guard let site = row.target?.site, site.key == name else { return name }
            return site.name ?? name
        }
        /// What finds the site's icon.
        public var domain: String? { row.registrable }
    }

    /// The app, by the bundle identifier the kernel knows it by.
    public let app: String
    public private(set) var sites: [Site] = []
    @ObservationIgnored private let store: KernelStore

    static let shown = 4
    static let span: UInt64 = 15 * 60_000

    public init(app: String, store: KernelStore) {
        self.app = app
        self.store = store
    }

    /// Whether an app's Info.plist is a browser's. Other apps open web links too; only
    /// browsers also hand the page being read to another device.
    public static func isBrowser(_ info: [String: Any]) -> Bool {
        let schemes = (info["CFBundleURLTypes"] as? [[String: Any]] ?? []).flatMap { $0["CFBundleURLSchemes"] as? [String] ?? [] }
        let activities = info["NSUserActivityTypes"] as? [String] ?? []
        return schemes.contains { $0.lowercased() == "https" } && activities.contains(NSUserActivityTypeBrowsingWeb)
    }

    public func load() async {
        guard store.status.isOpen else { return }
        let connection = store.connection
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        let filter = FlowFilter(app: app)
        async let open = connection.call(Methods.flowsList, FlowPage(filter: filter, limit: 500))
        async let ended = connection.call(Methods.flowsList, FlowPage(filter: filter, limit: 500, scope: .closed, sinceMs: now - min(now, Self.span)))
        let rows = ((try? await open)?.flows ?? []) + ((try? await ended)?.flows ?? [])
        var found = Self.rank(rows.map(FlowRow.init(flow:)), now: now)
        for i in found.indices {
            if let e = await store.explanation(of: found[i].row), let target = e.target { found[i].target = target }
        }
        guard !Task.isCancelled else { return }
        sites = found
    }

    /// The first few by traffic, halved for every five minutes since a site was used: what
    /// is being read or watched comes before what a page left behind merely keeps alive.
    static func rank(_ rows: [FlowRow], now: UInt64) -> [Site] {
        var weights: [String: Double] = [:]
        var newest: [String: FlowRow] = [:]
        for row in rows where row.kind != .rejected && row.domain != nil && !Reroute.isIP(row.host) {
            let name = row.registrable ?? row.host
            let used = row.downRate + row.upRate > 0 ? now : row.endedMs ?? row.startedMs
            let age = Double(now - min(now, used)) / 300_000
            weights[name, default: 0] += Double(row.downloaded + row.uploaded + 1) * pow(0.5, age)
            if newest[name].map({ $0.startedMs < row.startedMs }) != false { newest[name] = row }
        }
        return weights.sorted { $0.value != $1.value ? $0.value > $1.value : $0.key < $1.key }.prefix(shown).compactMap { name, _ in
            newest[name].map { Site(name: name, row: $0, target: $0.selectors.first?.group ?? $0.outbound) }
        }
    }

    /// Sends the whole site to `outbound` for an hour, as the connections' sheet would.
    public func send(_ site: Site, to outbound: String) async {
        guard store.status.isOpen, outbound != site.target else { return }
        let generation = store.info?.generation
        guard let config = try? await store.connection.call(Methods.configGet),
              let explanation = await store.explanation(of: site.row) else {
            store.actionError = L("暂时读不到规则，没有修改")
            return
        }
        var draft = RerouteDraft(
            generation: generation, host: site.row.host, registrable: site.row.registrable, current: site.target, outbound: outbound)
        draft.scope = site.row.registrable == nil ? .exact : .registrable
        draft.position = explanation.position
        await store.add(draft, rules: Profile.rules(config.config))
    }
}

extension KernelStore {
    /// How the rules of now send a connection.
    func explanation(of row: FlowRow, rules: [JSONValue] = []) async -> Explanation? {
        guard let record = try? await connection.call(Methods.routeExplain, Explain(row)) else { return nil }
        return Explanation(record: record, rules: rules)
    }
}
