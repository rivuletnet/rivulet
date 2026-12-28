import Foundation
import RivuletControl

/// The conclusions sample all three apps and the panel share (`apps/fixtures/conclusions`):
/// what `conclusions.list` answers with every level at once, the conclusions that ended and
/// the network they are about. The cross-platform test reads it with its expectations; the
/// screenshots show it as the home page's `levels` case.
public struct ConclusionSample: Sendable {
    /// The sample's own now (2026-12-18 10:21 +08:00, as its README says); its times are
    /// around it.
    public static let sampleNowMs: UInt64 = 1_797_560_460_000

    public var nowMs: UInt64
    /// The current network.
    public var networkId: String
    public var networks: [NetworkIdentity]
    /// The conclusions that hold.
    public var conclusions: [Conclusion]
    /// The conclusions that ended.
    public var ended: [ConclusionEnded]

    /// The folder under the repository.
    public static func folder(root: URL) -> URL {
        root.appendingPathComponent("apps/fixtures/conclusions")
    }

    /// The sample in `folder`, with every time moved so that its now is `now` when given.
    public static func load(folder: URL, now: Date? = nil) throws -> ConclusionSample {
        let by = now.map { Int64($0.timeIntervalSince1970 * 1000) - Int64(sampleNowMs) } ?? 0
        func read<T: Decodable>(_ name: String, as: T.Type) throws -> T {
            let data = try Data(contentsOf: folder.appendingPathComponent(name))
            guard by != 0 else { return try JSONDecoder().decode(T.self, from: data) }
            let moved = shift(try JSONSerialization.jsonObject(with: data), by: by)
            return try JSONDecoder().decode(T.self, from: JSONSerialization.data(withJSONObject: moved))
        }
        let networks = try read("network.list.json", as: [NetworkIdentity].self)
        return ConclusionSample(
            nowMs: UInt64(Int64(sampleNowMs) + by), networkId: networks.first?.id ?? "", networks: networks,
            conclusions: try read("conclusions.list.json", as: [Conclusion].self),
            ended: try read("conclusion_ended.json", as: [ConclusionEnded].self))
    }

    /// The timeline the kernel would keep for the sample: a `conclusion_started` for each
    /// conclusion that holds, a `conclusion_ended` for each that ended, oldest first.
    public var timeline: [TimelineEntry] {
        var entries: [[String: Any]] = []
        let encoder = JSONEncoder()
        for c in conclusions {
            guard let data = try? JSONSerialization.jsonObject(with: encoder.encode(c)) else { continue }
            entries.append([
                "at_ms": c.sinceMs, "level": c.level.rawValue, "network_id": networkId,
                "event": ["kind": "conclusion_started", "data": data],
            ])
        }
        for c in ended {
            guard let data = try? JSONSerialization.jsonObject(with: encoder.encode(c)) else { continue }
            entries.append([
                "at_ms": c.endedMs, "level": c.level.rawValue, "network_id": networkId, "ended": c.ended.rawValue,
                "ended_ms": c.endedMs, "event": ["kind": "conclusion_ended", "data": data],
            ])
        }
        let decoder = JSONDecoder()
        return entries.compactMap { e in
            (try? JSONSerialization.data(withJSONObject: e)).flatMap { try? decoder.decode(TimelineEntry.self, from: $0) }
        }
        .sorted { $0.atMs < $1.atMs }
    }

    /// The network names the sample gives, by id.
    public var networkNames: [String: String] {
        Dictionary(networks.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
    }

    private static func shift(_ value: Any, by: Int64) -> Any {
        if let dict = value as? [String: Any] {
            var out = dict
            for (k, v) in dict {
                if times.contains(k), let n = v as? NSNumber {
                    out[k] = NSNumber(value: n.int64Value + by)
                } else {
                    out[k] = shift(v, by: by)
                }
            }
            return out
        }
        if let list = value as? [Any] { return list.map { shift($0, by: by) } }
        return value
    }

    /// The keys that hold a time, not a length.
    static let times: Set<String> = ["since_ms", "ended_ms", "first_ms", "last_ms", "at_ms"]

    /// The sample the `levels` case shows, once the screenshots have read it. Tests run in
    /// parallel and pass theirs to `SampleKernel.home`.
    nonisolated(unsafe) public static var current: ConclusionSample?
}
