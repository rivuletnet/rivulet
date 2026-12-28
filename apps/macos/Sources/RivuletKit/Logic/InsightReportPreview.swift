import Foundation
import RivuletControl

package enum ReportError: Error {
    case invalidReport, tooLarge
}

/// Only the JSON Lines payload goes to the user's document. The paging cursor
/// contains a secret and is never part of the preview, a log, or the file.
package struct InsightReportPreview: Sendable {
    package static let categories: [ReportCategory] = [.addresses, .domains, .networks, .nodes, .services, .apps]
    package struct Category: Decodable, Sendable {
        package let category: ReportCategory
        package let kept: Bool
        package let values: Int
    }
    private struct Header: Decodable {
        struct Details: Decodable {
            struct Removed: Decodable {
                let flowsBeyondLimit: UInt64?
                let logsBeyondLimit: UInt64?
            }
            let removed: Removed?
            let categories: [Category]
            let sinceMs: UInt64
            let untilMs: UInt64
            let atMs: UInt64
            let keep: [ReportCategory]
        }
        let kind: String
        let report: Details
    }

    package let categories: [Category]
    package let data: Data
    package let lines: Int
    package let omitted: UInt64
    package let excerpt: String

    package static func load(_ query: InsightReportQuery, using connection: any KernelConnection) async throws -> Self {
        try await read(query) { try await connection.call(Methods.insightReport, $0) }
    }

    static func read(_ query: InsightReportQuery, limit: Int = 16 * 1024 * 1024,
                     fetch: (InsightReportQuery) async throws -> InsightReport) async throws -> Self {
        guard let keep = query.keep, query.after == nil, let since = query.sinceMs, let until = query.untilMs,
              since < until, until - since <= 35 * 24 * InsightInterval.hour else { throw ReportError.invalidReport }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        var request = query
        var header: Header.Details?
        var output = Data()
        var count = 0
        var excerpt = ""
        repeat {
            try Task.checkCancellation()
            let page = try await fetch(request)
            try Task.checkCancellation()
            if header == nil {
                guard let first = page.lines.first,
                      let result = try? decoder.decode(Header.self, from: Data(first.utf8)),
                      result.kind == "report" else { throw ReportError.invalidReport }
                let details = result.report
                guard details.sinceMs == since, details.untilMs == until, Set(details.keep) == Set(keep),
                      details.categories.count == categories.count,
                      Set(details.categories.map(\.category)) == Set(categories),
                      details.categories.allSatisfy({ $0.kept == keep.contains($0.category) }) else {
                    throw ReportError.invalidReport
                }
                header = details
            }
            for line in page.lines {
                guard !line.isEmpty, !line.utf8.contains(10), !line.utf8.contains(13) else {
                    throw ReportError.invalidReport
                }
                guard output.count + line.utf8.count + 1 <= limit else { throw ReportError.tooLarge }
                if count == 1 { excerpt = String(line.prefix(800)) }
                output.append(contentsOf: line.utf8)
                output.append(10)
                count += 1
            }
            guard let next = page.next else { break }
            guard !page.lines.isEmpty, next.atMs == header?.atMs, next.sinceMs == since, next.untilMs == until,
                  Set(next.keep) == Set(keep), !next.key.isEmpty else { throw ReportError.invalidReport }
            if let previous = request.after {
                guard next.key == previous.key, next.flowsSkipped == previous.flowsSkipped,
                      (next.part, next.sent) > (previous.part, previous.sent) else { throw ReportError.invalidReport }
            }
            request = InsightReportQuery(after: next)
        } while true
        guard let header else { throw ReportError.invalidReport }
        let (omitted, overflow) = (header.removed?.flowsBeyondLimit ?? 0)
            .addingReportingOverflow(header.removed?.logsBeyondLimit ?? 0)
        guard !overflow else { throw ReportError.invalidReport }
        return Self(categories: header.categories, data: output, lines: count, omitted: omitted, excerpt: excerpt)
    }
}
