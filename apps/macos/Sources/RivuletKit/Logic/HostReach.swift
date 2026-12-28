import Foundation
import RivuletControl

/// How the hosts that some connections went to are doing, by the rule the kernel tells at
/// `FlowTiming.failedStage`: a host tried many times is one, and one that works again none.
package struct HostReach: Equatable {
    /// One of the hosts in trouble.
    package struct Trouble: Equatable, Identifiable {
        package let host: String
        /// The connections to it that failed, whatever came between them.
        package let attempts: Int
        /// Where the last of them failed.
        package let stage: String
        /// Something had come from it each time.
        package let broken: Bool
        package var id: String { host }
    }

    private struct Host: Equatable {
        /// When the last connection that got through began.
        var through: UInt64?
        var failed: [(at: UInt64, stage: String, broken: Bool)] = []

        /// Those since then, once they are enough to say it is in trouble.
        var trouble: [(at: UInt64, stage: String, broken: Bool)] {
            let since = failed.filter { through == nil || $0.at > through! }
            return since.count > (through == nil ? 0 : 1) ? since : []
        }

        static func == (a: Host, b: Host) -> Bool {
            a.through == b.through && a.failed.elementsEqual(b.failed) { $0.at == $1.at && $0.stage == $1.stage && $0.broken == $1.broken }
        }
    }

    private var hosts: [String: Host] = [:]
    private var turnedAway: Set<String> = []

    package init() {}

    /// `direct` when no node carried it.
    package mutating func add(_ row: FlowRow, direct: Bool) {
        let host = row.host.lowercased()
        if InsightConnections.blocked(row) {
            turnedAway.insert(host)
        } else if InsightConnections.failed(row) {
            let stage = Self.stage(row, direct: direct), broken = row.timing?.failedStage == .transfer
            let times = row.tries.isEmpty ? [row.startedMs] : row.tries.map(\.atMs)
            hosts[host, default: Host()].failed += times.map { ($0, stage, broken) }
        } else if row.kind != .rejected, row.downloaded > 0 {
            hosts[host, default: Host()].through = max(hosts[host]?.through ?? 0, row.startedMs)
        }
    }

    /// The hosts in trouble, those tried most first.
    package var troubled: [Trouble] {
        hosts.compactMap { name, host in
            let trouble = host.trouble
            guard let last = trouble.max(by: { $0.at < $1.at }) else { return nil }
            return Trouble(host: name, attempts: host.failed.count, stage: last.stage, broken: trouble.allSatisfy(\.broken))
        }.sorted { $0.attempts != $1.attempts ? $0.attempts > $1.attempts : $0.host < $1.host }
    }

    /// The hosts the DNS server blocks.
    package var blocked: Int { turnedAway.subtracting(hosts.keys).count }

    /// Whether nothing of what `key` names works: that is what is marked red. For a site, also
    /// when the host a person opens does not. One host alone says nothing of an outbound, and
    /// connections whose app is not known have nothing in common.
    package func fails(_ key: LinkKey) -> Bool {
        if key == .unknownProcess { return false }
        let troubled = hosts.filter { !$0.value.trouble.isEmpty }
        if case .site(let site) = key, troubled[site] != nil || troubled["www." + site] != nil { return true }
        let least = key.axis == .exit ? 2 : 1
        return troubled.count >= least && hosts.values.allSatisfy { $0.through == nil }
    }

    /// `3 个域名没连上`, nil when all of them were.
    package static func words(_ troubled: [Trouble]) -> String? {
        troubled.isEmpty ? nil
            : TextTable.text(.word, troubled.allSatisfy(\.broken) ? "hosts.broken" : "hosts.unreached", ["count": String(troubled.count)])
    }

    private static func stage(_ row: FlowRow, direct: Bool) -> String {
        switch row.timing?.failedStage {
        case .resolve: TextTable.text(.stage, "resolve")
        case .connect: direct ? InsightLeg.site.title : InsightLeg.node.title
        case .tls: InsightLeg.node.title
        case .confirm: InsightLeg.site.title
        default: TextTable.text(.stage, "transfer")
        }
    }
}
