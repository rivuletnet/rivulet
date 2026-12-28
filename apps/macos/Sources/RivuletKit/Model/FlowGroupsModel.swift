import Foundation
import Observation
import RivuletControl

/// The insight page's 连接 half: the connections the page lists (`ConnectionsModel`) with
/// the choices that narrow them.
@MainActor @Observable
public final class FlowGroupsModel {
    public enum Scope: String, CaseIterable, Sendable {
        case current, all
    }

    public var scope: Scope = .current
    /// What the problems listed in 发现 do to connections, set by the window that lists them.
    @ObservationIgnored package var troubles: @MainActor () -> Troubles = { Troubles() }

    /// Names an app by its identifier (a bundle's or package's name), set by the views.
    @ObservationIgnored public var appName: @MainActor (String) -> String? = { _ in nil } { didSet { named = nil } }
    @ObservationIgnored private var named: LinkNaming?

    /// The names connections have under the configuration as it is.
    var naming: LinkNaming {
        let basis = LinkNaming.Basis(generation: store.flowGeneration, roles: store.flowRoles, rules: flows.rules)
        if let named, named.basis == basis { return named }
        let naming = LinkNaming(basis, app: appName, title: { [flows] in flows.ruleTitle($0) })
        named = naming
        return naming
    }

    @ObservationIgnored public let flows: ConnectionsModel
    @ObservationIgnored let store: KernelStore

    public init(store: KernelStore, flows: ConnectionsModel) {
        self.store = store
        self.flows = flows
    }

    /// The current network, when the scope is it and the kernel knows one.
    public var network: String? { scope == .current ? store.info?.network?.id : nil }

    /// The connections in scope: the page's live list, on the current network when that
    /// is the scope.
    public var rows: [FlowRow] {
        let all = flows.rows
        guard let id = network else { return all }
        return all.filter { $0.isOn(id) }
    }

    public func role(_ outbound: String) -> Catalog.Role? { store.flowRoles[outbound] }

    /// A frozen or compared connection keeps its original filter key even
    /// when the conditions of its rule arrive later.
    package func rule(_ trace: LinkTrace) -> LinkPoint {
        let title = flows.ruleTitle(trace.row, includingPast: true)
        return title.isEmpty ? trace.rule : LinkPoint(trace.rule.id, title)
    }

    /// The facts of the chosen connection, against its way out's usual figures.
    public func sheet(_ row: FlowRow, outbounds: InsightOutbounds?, now: Date = Date()) -> FlowFacts.Sheet {
        let role = role(row.outbound)
        let from = row.origin.map { o in InsightConnections.name(o) { appName($0) } }
        return FlowFacts.sheet(row, FlowFacts.Context(
            role: role, outbound: outbounds?.outbounds.first { $0.outbound == row.outbound }, from: from,
            rule: flows.ruleTitle(row, includingPast: true), now: now))
    }
}
