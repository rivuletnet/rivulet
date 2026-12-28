import Foundation
import Testing

import RivuletControl
@testable import RivuletKit

/// `apps/fixtures/sample` holds what the sample kernel answers, as JSON: the Windows client
/// plays it back, moved to the time it runs at. `RIVULET_WRITE_FIXTURES=1 swift test --filter
/// SampleFixture` writes it again after the sample changes. Its day starts at midnight in
/// Shanghai, so it is only compared there.
@Suite struct SampleFixtureTests {
    private static let now = Date(timeIntervalSince1970: Double(ConclusionSample.sampleNowMs) / 1000)

    @Test(.enabled(if: TimeZone.current.secondsFromGMT(for: now) == 8 * 3600)) func theRecordedSampleIsTheSampleKernels() throws {
        let root = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../../..").standardized
        let folder = root.appending(path: "apps/fixtures/sample")
        let now = Self.now
        let kernel = SampleKernel(now: now)
        let sample = try ConclusionSample.load(folder: ConclusionSample.folder(root: root), now: now)
        // The configuration's schema is the repository's own (`crates/config/schema`).
        var files = ["kernel.json": kernel.responses.filter { $0.key != Methods.configSchema.name }]
        for scenario in HomeScenario.allCases where scenario != .rule {
            files["home-\(scenario.rawValue).json"] = SampleKernel.home(
                scenario, state: kernel.response(Methods.stateGet.name, as: RuntimeState.self),
                info: kernel.response(Methods.daemonInfo.name, as: DaemonInfo.self), now: now, sample: sample)
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes, .prettyPrinted]
        for (name, responses) in files {
            let answers = responses.compactMapValues { ($0 as? any Encodable).map(Answer.init) }
            #expect(answers.count == responses.count)
            // The sample's configuration file is in this machine's temporary folder and its
            // history names this machine's user, and no recorded sample may hold a public address.
            let text = String(decoding: try encoder.encode(answers), as: UTF8.self)
                .replacingOccurrences(of: SampleKernel.configPath, with: "rivulet-sample/config.jsonc")
                .replacingOccurrences(of: "\"actor\" : \"\(NSUserName())\"", with: "\"actor\" : \"alice\"")
                .replacingOccurrences(of: "93.184.215.14", with: "192.0.2.14")
                .replacingOccurrences(of: "company-naive", with: "tokyo-naive")
            let data = Data((text + "\n").utf8)
            let url = folder.appending(path: name)
            if ProcessInfo.processInfo.environment["RIVULET_WRITE_FIXTURES"] != nil {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                try data.write(to: url)
            }
            #expect(try Data(contentsOf: url) == data, "\(name) is out of date")
        }
    }

    private struct Answer: Encodable {
        let value: any Encodable
        func encode(to encoder: any Encoder) throws { try value.encode(to: encoder) }
    }
}
