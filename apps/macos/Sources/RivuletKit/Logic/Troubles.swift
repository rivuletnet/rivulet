import RivuletControl

/// What a connection, an app, a site or an outbound is caught in: a problem that 发现 lists.
package struct Trouble: Equatable, Sendable {
    package let problem: InsightProblem
    /// What the problem does to it.
    package let condition: InsightCondition

    package static func == (a: Self, b: Self) -> Bool { a.problem.id == b.problem.id && a.condition == b.condition }
}

/// The problems 发现 lists as going on, asked by everything that marks a connection or what it
/// is of. So the mark beside a name, the red of a connection and that of the count of the
/// failed ones never disagree, and nothing is red while 发现 says that nothing is wrong.
package struct Troubles {
    private var named: [LinkKey: Trouble] = [:]
    private var networks: [(id: String, trouble: Trouble)] = []

    package init(_ problems: [InsightProblem] = []) {
        for problem in problems where problem.endedMs == nil && problem.tone != .note {
            let condition: InsightCondition = problem.kind == .failing ? .failing : .slow
            if problem.object.kind == .network {
                networks.append((problem.object.name, Trouble(problem: problem, condition: condition)))
            } else if problem.kind == .failing || problem.kind == .slow, let point = problem.point {
                mark(point.id, Trouble(problem: problem, condition: condition))
            }
            for site in problem.sites ?? [] where site.condition != .fine {
                mark(.site(site.site.key), Trouble(problem: problem, condition: site.condition))
            }
        }
    }

    private mutating func mark(_ key: LinkKey, _ trouble: Trouble) { named[key] = Self.worse(named[key], trouble) }

    package static func worse(_ a: Trouble?, _ b: Trouble?) -> Trouble? {
        guard let a, let b else { return a ?? b }
        return b.condition == .failing && a.condition != .failing ? b : a
    }

    /// Of a site or an outbound by itself.
    package subscript(key: LinkKey) -> Trouble? { named[key] }
    package var conditions: [LinkKey: InsightCondition] { named.mapValues(\.condition) }

    /// The one a connection failed in. Nil for one that did not fail, and for one that failed
    /// with nothing listed: then it is no more than a connection that failed.
    package func of(_ row: FlowRow) -> Trouble? {
        guard InsightConnections.failed(row), !InsightConnections.blocked(row) else { return nil }
        let target = row.poolTarget
        let trouble = Self.worse(named[.site(target.site?.key ?? target.key)] ?? named[.site(target.key)], named[.exit(row.outbound)])
        return trouble ?? networks.first { $0.id == row.networkId }?.trouble
    }
}
