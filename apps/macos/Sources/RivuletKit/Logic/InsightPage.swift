import Foundation
import RivuletControl

/// What the rest of the app names of 洞察: a network, a node or a domain.
public enum InsightPage {
    public enum Kind: String, CaseIterable, Sendable {
        case network, node, service
    }

    /// One object: a network by its identifier, a node (a leaf outbound) or a service
    /// (or registrable domain) by name.
    public struct Subject: Hashable, Sendable {
        public var kind: Kind
        public var name: String

        public init(_ kind: Kind, _ name: String) {
            self.kind = kind
            self.name = name
        }
    }

    /// The object an event is about.
    public static func destination(_ entry: TimelineEntry, input: HomeLayers.Input) -> Subject? {
        func outbound(_ name: String, on network: String) -> Subject {
            input.roles[name] == .direct ? Subject(.network, network) : Subject(.node, name)
        }
        switch entry.event.payload {
        case .insightFindingStarted(let f), .insightFindingEnded(let f):
            let key = f.evidence.first?.key
            switch f.cause?.kind {
            case .localNetwork?, .dns?: return Subject(.network, f.network)
            case .outbound?: return (f.cause?.outbound ?? key?.outbound).map { outbound($0, on: f.network) }
            default:
                if let name = f.cause?.service ?? key?.name { return Subject(.service, name) }
                return key?.outbound.map { outbound($0, on: f.network) } ?? Subject(.network, f.network)
            }
        case .groupSwitched(let g):
            guard let network = entry.networkId else { return nil }
            return (g.member ?? g.previous).map { outbound($0, on: network) }
        case .networkChanged(let change):
            return change.network.map { Subject(.network, $0.id) }
        default: return nil
        }
    }

    /// The aggregate that stands for a service: on the busiest outbound with a problem when
    /// one has, so its figures and its problem are of the same path; the busiest otherwise.
    static func shownRow(_ rows: [InsightRow]) -> InsightRow? {
        primaryRow(rows.filter { $0.states?.contains(.slower) == true })
            ?? primaryRow(rows.filter { !($0.states ?? []).isEmpty }) ?? primaryRow(rows)
    }

    /// Rank outbounds across both families and transports before choosing one aggregate.
    private static func primaryRow(_ rows: [InsightRow]) -> InsightRow? {
        func flows(_ rows: [InsightRow]) -> UInt64 { rows.reduce(0) { $0 + $1.counts.flows } }
        let by = Dictionary(grouping: rows.filter { $0.key.outbound != nil }) { $0.key.outbound! }
        let primary = by.max { flows($0.value) < flows($1.value) || (flows($0.value) == flows($1.value) && $0.key > $1.key) }
        return primary?.value.max { $0.counts.flows < $1.counts.flows }
    }
}
