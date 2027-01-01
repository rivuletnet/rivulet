import RivuletControl
import RivuletKit

/// A route can use different nodes for streams and datagrams. Keep each name
/// paired with its own reading, source, reference and destination in Insights.
package struct OverviewReadings {
    package enum Path: Hashable {
        case node(String)
        case service(String)
    }

    package struct Entry: Identifiable {
        package let id: Path
        package let title: String
        package let subtitle: String
        package let measure: HomeLayers.Measure?
        package let source: HomeLayers.RttSource?
        /// The groups that lead to a node, the first one first.
        package let routes: [HomeLayers.NodeRow]
        package let service: HomeLayers.Service?
        package let notes: [HomeConclusions.Line]
        package let switched: String?

        // A higher failure rate or a slower connection stage says nothing about
        // the round trip displayed next to it. Mark the object in that case.
        private func describesReading(_ line: HomeConclusions.Line) -> Bool {
            guard measure != nil, probe == nil, line.tone == .problem, line.conclusion.kind == .nodeSlow,
                let args = line.conclusion.args, args["stage"] == InsightStage.nodeRtt.rawValue
            else { return false }
            if let node = args["outbound"], node != key { return false }
            return args["states"]?.split(whereSeparator: { $0 == "," || $0 == " " }).contains("slower") == true
        }

        package var highlightReading: Bool { notes.contains(where: describesReading) }

        package var flagObject: Bool {
            notes.contains { $0.tone == .problem && !describesReading($0) }
        }

        // The diagnosis can cover a different time window. Omit it only when
        // the two figures above already give exactly the same information.
        package var extraNotes: [HomeConclusions.Line] {
            notes.filter { line in
                guard describesReading(line), let args = line.conclusion.args, args["states"] == "slower",
                    args["failure_rate"] == nil, let current = args["median_ms"].flatMap(Double.init),
                    let usual = args["reference_median_ms"].flatMap(Double.init)
                else { return true }
                return current != measure?.median || usual != measure?.reference
            }
        }

        package var group: HomeLayers.NodeRow? { routes.first }

        package var probe: UInt64? {
            if case .probe(let timestamp) = source { return timestamp }
            return nil
        }

        package var key: String {
            switch id {
            case .node(let name), .service(let name): name
            }
        }

        package var metric: String { service != nil ? L("首字节时间") : probe == nil ? L("往返延迟") : TextTable.text(.word, "group_switch_reason.probe") }
        /// What the bar beside the figure shows: a test is not on the scale of round trips.
        package var bar: HomeLayers.Measure? { probe == nil ? measure : nil }
        package var reading: String { measure.map { Format.ms($0.median) } ?? "—" }

        package var comparison: String? {
            guard let value = measure?.reference else { return nil }
            return L("平时 ") + Format.ms(value)
        }

        @MainActor package var hint: String {
            let description = measure.map { $0.words(metric) } ?? metric + " " + reading
            return ([title, subtitle, description] + [switched].compactMap { $0 } + notes.map(\.line))
                .filter { !$0.isEmpty }.joined(separator: "\n")
        }
    }

    /// Each empty state belongs to the same snapshot as its rows. A missing report,
    /// including one from the previous network, says nothing about this one.
    package let nodesRead: Bool
    package let servicesRead: Bool
    package let nodes: [Entry]
    package let services: [Entry]
    package let serviceCount: Int
    package let direct: Bool
    package let global: Bool
    package let network: HomeLayers.Network
    package let networkNotes: [HomeConclusions.Line]
    package let limit: Double

    /// - Parameter held: What keeps its place, in order: what the pointer is over must not move.
    package init(_ input: HomeLayers.Input, count: Int, held: [Path] = []) {
        nodesRead = input.info != nil && input.runtime != nil && input.outbounds != nil
        servicesRead = input.info != nil && input.services != nil
        let facts = input.factsOnly
        let lines = HomeConclusions.lines(facts.conclusions, current: facts.info?.network?.id, names: facts.networkNames)
        let changes = HomeConclusions.switches(facts.timeline, now: facts.nowMs, names: facts.networkNames)
        network = HomeLayers.network(facts)
        networkNotes = lines.filter { $0.place == .network }
        let groups: [HomeLayers.NodeRow]
        switch HomeLayers.nodes(facts, includeRemaining: true) {
        case .direct:
            direct = true
            global = false
            groups = []
        case .global(let row):
            direct = false
            global = true
            groups = row.map { [$0] } ?? []
        case .rows(let rows, _):
            direct = false
            global = false
            groups = rows
        }
        let nodeNotes = lines.filter {
            $0.place == .node || ($0.place == .card && [.node, .group].contains($0.conclusion.object.kind))
        }
        // Split routes before grouping: a UDP member can be another group's TCP member.
        // HomeLayers has already chosen one reading per leaf, independent of its route.
        var routes: [String: [HomeLayers.NodeRow]] = [:]
        var order: [String] = []
        for row in groups {
            for name in [row.node, row.udpNode].compactMap({ $0 }) {
                if routes[name] == nil { order.append(name) }
                routes[name, default: []].append(row)
            }
        }
        let entries = order.compactMap { name -> Entry? in
            guard let rows = routes[name], let first = rows.first else { return nil }
            let source = first.node == name ? first.source : first.udpSource
            let measure = first.node == name ? first.rtt : first.udpRtt
            let names = rows.compactMap(\.group)
            let tcp = rows.contains { $0.node == name && $0.tcpFlows > 0 }
            let udp = rows.contains { ($0.udpNode ?? $0.node) == name && $0.udpFlows > 0 }
            let suffix: String?
            if case .probe(let stamp) = source {
                suffix = Format.ago(stamp, now: facts.now)
            } else {
                suffix = tcp && udp ? nil : udp ? "UDP" : "TCP"
            }
            var route = names.joined(separator: L("、"))
            if let suffix, suffix.lowercased() != route.lowercased() {
                route += route.isEmpty ? suffix : " · " + suffix
            }
            var seen: Set<String> = []
            let notes = nodeNotes.filter {
                let object = $0.conclusion.object
                let matches = object.kind == .group ? names.contains(object.name) : name == object.name
                return matches && seen.insert($0.id).inserted
            }
            // A TCP switch belongs only to that member, even on a split route.
            let switched = rows.compactMap { row in
                row.node == name && row.switched != nil ? changes.first { $0.group == row.group }?.text : nil
            }
            return Entry(
                id: .node(name), title: name, subtitle: route, measure: measure, source: source,
                routes: rows, service: nil, notes: notes,
                switched: switched.isEmpty ? nil : switched.joined(separator: "\n"))
        }
        nodes = held.compactMap { id in entries.first { $0.id == id } } + entries.filter { !held.contains($0.id) }

        let (sites, total) = HomeLayers.serviceSummary(facts, limit: count, held: held.compactMap {
            if case .service(let name) = $0 { name } else { nil }
        })
        serviceCount = total
        let names = SiteNames.clashing(sites.map { ($0.name, $0.label) })
        services = sites.map { item in
            let via = item.outbound.map(Labels.outbound)
            let subtitle = [names.contains(item.label) ? item.name : nil, via].compactMap { $0 }.joined(separator: " · ")
            return Entry(
                id: .service(item.name), title: item.label, subtitle: subtitle,
                measure: item.firstDownload?.measure, source: nil, routes: [], service: item,
                notes: lines.filter { $0.conclusion.object.kind == .site && $0.conclusion.object.name == item.name }, switched: nil)
        }

        // Compare milliseconds on one scale across the two columns. Offscreen
        // outliers shouldn't compress a whole screen of ordinary readings.
        let visible = nodes.prefix(count) + services.prefix(count)
        let longest = visible.compactMap(\.bar).reduce(0.0) {
            max($0, $1.median, $1.reference ?? 0)
        }
        limit = max(400, (longest / 100).rounded(.up) * 100)
    }
}

extension OverviewReadings {
    package static func percent(_ share: Double) -> String {
        share > 0 ? HomeLayersFormat.percent(share) : "0%"
    }
}
