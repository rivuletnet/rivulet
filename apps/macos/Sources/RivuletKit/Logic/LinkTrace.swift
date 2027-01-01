import Foundation
import RivuletControl

/// Display names are not identities. In particular a rule number is local to a
/// configuration generation, and several applications can share the same name.
package enum LinkKey: Hashable, Codable, Sendable {
    case source(String, String)
    case inlet(String)
    case rule(UInt64, String)
    case group(String)
    case exit(String)
    case blocked
    case host(String)
    case target(String, String)
    /// A registrable domain, or the main one of a service whose domains count as one.
    case site(String)
    case network(String)
    case failureStage(String)

    /// What the kernel calls the source of connections whose app it could not tell.
    package static let unknownProcess = LinkKey.source(FlowOriginKind.system.rawValue, "unknown")

    package enum Axis: Int, CaseIterable, Sendable {
        case source, inlet, rule, group, exit, host, target, network, failureStage, site
    }

    package var axis: Axis {
        switch self {
        case .source: .source
        case .inlet: .inlet
        case .rule: .rule
        case .group: .group
        case .exit, .blocked: .exit
        case .host: .host
        case .target: .target
        case .site: .site
        case .network: .network
        case .failureStage: .failureStage
        }
    }
}

package struct LinkPoint: Hashable, Codable, Sendable, Identifiable {
    package let id: LinkKey
    package let title: String

    package init(_ id: LinkKey, _ title: String) {
        self.id = id
        self.title = title
    }

    package init(site target: FlowTarget) {
        let shown = target.kind == .domain ? target.site?.name ?? target.site?.key ?? target.key : InsightConnections.name(target)
        self.init(.site(target.site?.key ?? target.key), shown.isEmpty ? L("目标未知") : shown)
    }

    package init(site: SiteKey) {
        self.init(.site(site.key), site.name ?? site.key)
    }

    package init(_ subject: InsightPage.Subject) {
        switch subject.kind {
        case .node: self.init(.exit(subject.name), subject.name)
        case .network: self.init(.network(subject.name), subject.name)
        case .service: self.init(.target(ServiceLabel.isDomain(subject.name) ? "domain" : "service", subject.name), ServiceLabel.label(subject.name))
        }
    }
}

extension FlowRow {
    var poolOrigin: FlowOrigin {
        if let origin { return origin }
        if let app { return FlowOrigin(key: app, kind: .app) }
        return FlowOrigin(key: "unknown", kind: .system)
    }
    var poolTarget: FlowTarget {
        target ?? FlowTarget(host: host, key: registrable ?? host, kind: domain == nil ? .address : .domain)
    }
}

/// What a connection's ends are called and how it stands: what a second of traffic leaves alone.
package final class LinkNames: Equatable, Sendable {
    let kind: FlowRow.Kind
    let record: FlowRecord
    let source, inlet, rule, exit, host, site: LinkPoint
    let status: InsightConnections.Show
    let direct: Bool
    /// Who gave them, when one that names a whole list did.
    fileprivate let naming: LinkNaming?

    fileprivate init(_ row: FlowRow, app: (String) -> String?, ruleTitle: String?, role: Catalog.Role?, naming: LinkNaming? = nil) {
        kind = row.kind
        record = row.record
        self.naming = naming
        let from = row.poolOrigin
        source = LinkPoint(.source(from.kind.rawValue, from.key), InsightConnections.name(from, appName: app))
        inlet = LinkPoint(.inlet(row.inbound), row.inbound.isEmpty ? L("入口未知") : row.inbound)
        let caption = ruleTitle ?? row.rule
        rule = LinkPoint(.rule(row.generation, row.kind == .rejected ? row.rule : row.reason), caption.isEmpty ? L("规则未知") : caption)
        exit = LinkPoint(row.hasExit ? .exit(row.outbound) : .blocked,
                         InsightConnections.exit(row, role: role))
        host = LinkPoint(.host(row.host.lowercased()), row.host.isEmpty ? L("目标未知") : row.host)
        site = LinkPoint(site: row.poolTarget)
        direct = role == .direct
        if row.fellBack { status = .all }
        else if row.kind == .rejected || InsightConnections.blocked(row) { status = .rejected }
        else if row.kind == .active { status = .active }
        else if InsightConnections.failed(row) { status = .failed }
        else { status = .all }
    }

    package static func == (a: LinkNames, b: LinkNames) -> Bool {
        a === b || a.record == b.record && a.status == b.status && a.direct == b.direct && a.source == b.source && a.inlet == b.inlet
            && a.rule == b.rule && a.exit == b.exit && a.host == b.host && a.site == b.site
    }
}

/// Names the connections of a list as one configuration has them, each of them once. Another
/// configuration, or other names for apps, take another one of these.
@MainActor package final class LinkNaming {
    struct Basis: Equatable {
        let generation: UInt64?
        let roles: KernelStore.FlowRoles
        let rules: [JSONValue]
    }

    let basis: Basis
    private let app: (String) -> String?
    private let title: (FlowRow) -> String
    private var titles: [String: String] = [:]

    init(_ basis: Basis, app: @escaping (String) -> String?, title: @escaping (FlowRow) -> String) {
        self.basis = basis
        self.app = app
        self.title = title
    }

    func names(_ row: FlowRow) -> LinkNames {
        if let known = row.names, known.naming === self, known.kind == row.kind { return known }
        let names = LinkNames(row, app: app, ruleTitle: rule(row),
                              role: row.generation == basis.generation ? basis.roles[row.outbound] : nil, naming: self)
        row.names = names
        return names
    }

    private func rule(_ row: FlowRow) -> String {
        guard row.kind != .rejected, row.generation == basis.generation else { return row.rule }
        if let title = titles[row.reason] { return title }
        let title = title(row)
        titles[row.reason] = title
        return title
    }
}

package struct LinkTrace: Identifiable, Equatable, Sendable {
    package let row: FlowRow
    private let names: LinkNames
    /// The listed problem it failed in.
    package private(set) var trouble: Trouble?

    package var id: FlowRecord { names.record }
    package var source: LinkPoint { names.source }
    package var inlet: LinkPoint { names.inlet }
    package var rule: LinkPoint { names.rule }
    package var exit: LinkPoint { names.exit }
    package var host: LinkPoint { names.host }
    package var site: LinkPoint { names.site }
    package var status: InsightConnections.Show { names.status }
    package var direct: Bool { names.direct }

    package init(_ row: FlowRow, app: (String) -> String? = { _ in nil },
                 ruleTitle: String? = nil, role: Catalog.Role? = nil) {
        self.init(row, LinkNames(row, app: app, ruleTitle: ruleTitle, role: role))
    }

    init(_ row: FlowRow, _ names: LinkNames) {
        self.row = row
        self.names = names
    }

    package func judged(by troubles: Troubles) -> LinkTrace {
        var out = self
        out.trouble = troubles.of(row)
        return out
    }

    package var groups: [LinkPoint] {
        row.selectors.map { LinkPoint(.group($0.group), $0.group) }
    }

    package func contains(_ key: LinkKey) -> Bool {
        switch key.axis {
        case .source: return key == source.id
        case .inlet: return key == inlet.id
        case .rule: return key == rule.id
        case .group: return row.selectors.contains { .group($0.group) == key }
        case .exit: return key == exit.id
        case .host: return key == host.id
        // A site can also be asked for by one of its domains.
        case .site: return key == site.id || key == .site(row.poolTarget.key)
        case .target:
            if case .target("service", let name) = key { return row.service == name }
            let target = row.poolTarget
            return key == .target(target.kind.rawValue, target.key)
        case .network: return row.networkId.map { LinkKey.network($0) == key } ?? false
        case .failureStage:
            return status == .failed && row.timing?.failedStage.map { LinkKey.failureStage($0.rawValue) == key } == true
        }
    }

    /// Where it lost most of its time, when it was slow: `慢在解析域名`.
    package var slow: String? {
        guard status != .failed, let leg = row.timing?.slowIn else { return nil }
        return TextTable.phrase(.leg, leg.rawValue + "/slow", ["outbound": exit.title, "subject": host.title])
    }

    package var path: [LinkPoint] { [source, inlet, rule] + groups + [exit, host] }

    package func matches(_ query: String) -> Bool {
        query.isEmpty || source.title.localizedCaseInsensitiveContains(query) || host.title.localizedCaseInsensitiveContains(query) ||
            rule.title.localizedCaseInsensitiveContains(query) || row.matches(query) || site.title.localizedCaseInsensitiveContains(query) ||
            exit.title.localizedCaseInsensitiveContains(query) || inlet.title.localizedCaseInsensitiveContains(query) ||
            row.selectors.contains { $0.group.localizedCaseInsensitiveContains(query) }
    }
}
