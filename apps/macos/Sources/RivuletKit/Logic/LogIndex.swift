import RivuletControl

/// The log strip is ordered by sequence, not wall clock. Each column has an actual
/// destination in the list, including when several identical events fold into one row.
public struct LogIndex: Sendable {
    public struct Mark: Sendable {
        public let id: UInt64
        public let level: LogLevel
        public let time: UInt64
        public let count: Int
    }

    public let marks: [Mark]
    public let errors: Int
    public let warnings: Int

    public init(_ lines: [LogLine]) {
        var errors = 0
        var warnings = 0
        marks = lines.map { line in
            if line.level == .error { errors += line.count }
            if line.level == .warn { warnings += line.count }
            return Mark(id: line.id, level: line.level, time: line.last.timeMs, count: line.count)
        }
        self.errors = errors
        self.warnings = warnings
    }

    /// Walk toward older matching rows, wrapping at the first one.
    public func previous(_ level: LogLevel, before id: UInt64?) -> Mark? {
        if let id, let match = marks.last(where: { $0.id < id && $0.level == level }) { return match }
        return marks.last { $0.level == level }
    }

    /// Keep a solitary failure visible even among thousands of normal entries.
    public func columns(limit: Int, selected: UInt64?) -> [Mark] {
        guard limit > 0 else { return [] }
        if marks.count <= limit { return marks }
        return (0..<limit).map { i in
            let group = marks[(i * marks.count / limit)..<((i + 1) * marks.count / limit)]
            return group.last(where: { $0.id == selected }) ?? group.last(where: { $0.level == .error })
                ?? group.last(where: { $0.level == .warn }) ?? group[group.startIndex]
        }
    }
}
