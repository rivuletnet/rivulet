import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The cross-platform check: the shared conclusions sample (`apps/fixtures/conclusions`)
/// placed, colored and notified as its expectations say, by the same code the home page, 最近
/// and the notifications use.
@Suite struct ConclusionsFixtureTests {
    static let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../..").standardizedFileURL

    struct Row: Decodable, Equatable, CustomStringConvertible {
        var key: String
        var places: [String]
        var tone: String
        var notify: Bool
        var ended: Bool?

        var description: String { "\(key)\(ended == true ? " (ended)" : ""): \(places) \(tone), notify \(notify)" }
    }

    @Test func theSampleReadsAsExpected() throws {
        let folder = ConclusionSample.folder(root: Self.root)
        let sample = try ConclusionSample.load(folder: folder)
        let expected = try JSONDecoder().decode([Row].self, from: Data(contentsOf: folder.appendingPathComponent("expected.json")))

        let names = sample.networkNames
        let lines = HomeConclusions.lines(sample.conclusions, current: sample.networkId, names: names)
        var recent: [String: HomeLayers.Recent] = [:]
        for e in sample.timeline {
            switch e.event.payload {
            case .conclusionStarted(let c): recent[c.key] = HomeConclusions.recent(e, names: names)
            case .conclusionEnded(let c): recent["ended:" + c.key] = HomeConclusions.recent(e, names: names)
            default: break
            }
        }

        var actual: [Row] = []
        for c in sample.conclusions {
            let line = lines.first { $0.conclusion.key == c.key }
            let shown = recent[c.key]
            if let line, let shown {
                #expect(line.tone.rawValue == shown.tone.rawValue, "\(c.key): one tone on the page and in 最近")
            }
            actual.append(
                Row(
                    key: c.key, places: (line.map { [$0.place.rawValue] } ?? []) + (shown == nil ? [] : ["recent"]),
                    tone: line?.tone.rawValue ?? shown?.tone.rawValue ?? "none",
                    notify: HomeConclusions.notifies(c.level, quiet: c.quiet == true)))
        }
        for c in sample.ended {
            let shown = recent["ended:" + c.key]
            actual.append(
                Row(key: c.key, places: shown == nil ? [] : ["recent"], tone: shown?.tone.rawValue ?? "none", notify: false, ended: true))
        }
        let id = { (r: Row) in r.key + (r.ended == true ? " ended" : "") }
        #expect(Set(actual.map(id)) == Set(expected.map(id)), "every row of the expectations, and only those")
        for row in expected {
            #expect(actual.first { id($0) == id(row) } == row)
        }
    }

}
