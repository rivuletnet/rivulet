import Foundation
import RivuletControl

extension FlowRow {
    /// Whether it is of an app, a site or an outbound, as `LinkTrace` would say.
    func belongs(to key: LinkKey) -> Bool {
        switch key {
        case .source(let kind, let key): poolOrigin.kind.rawValue == kind && poolOrigin.key == key
        case .exit(let tag): hasExit && outbound == tag
        case .site(let site):
            if let known = poolTarget.site?.key { known == site || poolTarget.key == site } else { poolTarget.key == site }
        default: false
        }
    }

    /// Rivulet's own connections show to someone who asks for them by one of `chosen`, not
    /// among the user's.
    func isAside(from chosen: [LinkKey]) -> Bool {
        origin?.kind == .rivulet && !chosen.contains(.source(poolOrigin.kind.rawValue, poolOrigin.key))
    }
}

/// What the listed period's connections say of one app, site or outbound, whatever else
/// the list is narrowed to.
package struct SubjectLive: Equatable {
    package private(set) var total = 0, active = 0
    package private(set) var down: UInt64 = 0, up: UInt64 = 0
    /// Of the network that most of them use: one through another node for its UDP alone does
    /// not make a site go that way.
    package private(set) var latest: FlowRow?
    package private(set) var usesUDP = false
    /// The hosts in trouble, and whether that is all of them.
    package let troubled: [HostReach.Trouble]
    package let fails: Bool
    /// The listed problem it is caught in, as the list marks it.
    package let trouble: Trouble?
    /// The hosts the DNS server blocks.
    package let blocked: Int
    /// The same of each site, for an app or an outbound.
    package let sites: [String: Site]
    private let conditions: [LinkKey: InsightCondition]

    /// How a site of it is doing, as the list marks it.
    package func condition(of site: String) -> InsightCondition {
        conditions[.site(site)] ?? sites[site]?.trouble?.condition ?? .fine
    }

    package struct Site: Equatable {
        package let troubled: [HostReach.Trouble]
        package let trouble: Trouble?
    }

    package init(_ rows: [FlowRow], of key: LinkKey, in range: Range<UInt64>, troubles: Troubles = Troubles(), isDirect: (FlowRow) -> Bool) {
        var failedIn: Trouble?
        var reach = HostReach(), sites: [String: HostReach] = [:], failed: [String: Trouble] = [:]
        var lately: [Network: (count: Int, row: FlowRow)] = [:]
        for row in rows where row.belongs(to: key) && ConnectionTimeline.overlaps(row, range) {
            total += 1
            if row.kind == .active {
                active += 1
                down &+= row.downRate
                up &+= row.upRate
            }
            if row.kind != .rejected, row.network == .udp { usesUDP = true }
            if row.kind != .rejected {
                let known = lately[row.network]
                lately[row.network] = ((known?.count ?? 0) + 1, known.map { $0.row.startedMs < row.startedMs ? row : $0.row } ?? row)
            }
            failedIn = Troubles.worse(failedIn, troubles.of(row))
            let direct = isDirect(row)
            reach.add(row, direct: direct)
            if key.axis != .site {
                let site = row.poolTarget.site?.key ?? row.poolTarget.key
                sites[site, default: HostReach()].add(row, direct: direct)
                failed[site] = Troubles.worse(failed[site], troubles.of(row))
            }
        }
        latest = lately.max { ($0.value.count, $0.key == .tcp ? 1 : 0) < ($1.value.count, $1.key == .tcp ? 1 : 0) }?.value.row
        troubled = reach.troubled
        blocked = reach.blocked
        fails = reach.fails(key)
        trouble = troubles[key] ?? failedIn
        var found: [String: Site] = [:]
        for (site, reach) in sites {
            let troubled = reach.troubled
            if !troubled.isEmpty { found[site] = Site(troubled: troubled, trouble: troubles[.site(site)] ?? failed[site]) }
        }
        self.sites = found
        conditions = troubles.conditions
    }
}

extension InsightSiteDetail {
    /// As the site goes now: the kernel said where it does when it was asked, and its connections
    /// since then tell at once that it goes another way. One from before tells nothing: the kernel
    /// is asked again as soon as something can send the site another way (``KernelStore/turns``).
    package func going(by live: SubjectLive) -> InsightSiteDetail {
        guard let row = live.latest, row.startedMs > atMs, !row.outbound.isEmpty,
              outbounds.first(where: { $0.current == true })?.outbound != row.outbound else { return self }
        var way = outbounds.first { $0.outbound == row.outbound } ?? InsightSiteOutbound(
            condition: .fine, downloadedBytes: 0, failed: 0, flows: 0, outbound: row.outbound,
            response: InsightMeasure(enough: false, samples: 0), uploadedBytes: 0)
        way.current = true
        var out = self
        out.outbounds = [way] + outbounds.filter { $0.outbound != row.outbound }.map {
            var other = $0
            other.current = nil
            return other
        }
        out.usage.outbound = row.outbound
        out.usage.response = way.response
        out.usage.condition = way.condition
        out.usage.problem = nil
        out.slowIn = nil
        return out
    }
}

extension InsightSiteDetail {
    /// With what a test measured where its connections were too few to tell.
    package func tested(_ way: InsightSiteOutbound?) -> InsightSiteDetail {
        guard let way else { return self }
        var out = self
        guard let i = outbounds.firstIndex(where: { $0.outbound == way.outbound }) else {
            out.outbounds.append(way)
            return out
        }
        guard outbounds[i].response.nowMs == nil else { return self }
        out.outbounds[i].response.nowMs = way.response.nowMs
        out.outbounds[i].segments = way.segments
        return out
    }
}

extension LinkListing {
    /// Over the listed period, on the listed network, of the connections the list is about.
    @MainActor package func live(_ key: LinkKey, _ state: LinkInvestigation) -> SubjectLive {
        let chosen = state.current.id + [key], sample = state.evidenceTitle != nil
        let rows = frame.rows.filter { sample || !$0.isAside(from: chosen) }
        return SubjectLive(rows, of: key, in: state.period.bounds(frame.end), troubles: model.troubles(), isDirect: { model.store.isDirect($0) })
    }
}
