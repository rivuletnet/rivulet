import Foundation
import RivuletControl

/// The configurations as they are on disk: what an uninstalled or stopped service left, for
/// the page that lists them while no kernel is there to ask. Which there are, and not what they
/// hold: that is in files of the kernel's own.
public struct KeptProfiles: Equatable, Sendable {
    public var profiles: [ProfileInfo] = []
    /// Those whose files are for the administrator only, so that where they come from is not known.
    public var closed: Set<String> = []

    public static let none = KeptProfiles()

    private struct Selection: Decodable { var name: String }

    /// Beside `file`, the one the service starts with, the others are in `profiles`, and so is
    /// what the kernel remembers about them: the name it was given and the one in use.
    public static func read(_ file: String) -> KeptProfiles {
        let first = URL(fileURLWithPath: file)
        let folder = first.deletingLastPathComponent().appending(path: "profiles")
        let manager = FileManager.default
        guard manager.fileExists(atPath: file) else { return none }
        let there = (try? manager.contentsOfDirectory(atPath: folder.path)) ?? []
        func remembered(_ what: String) -> Data? {
            let named = there.filter { $0.hasPrefix(".\(what)-") }
            // Of several files the service was started with, whose it is cannot be told here.
            return named.count == 1 ? try? Data(contentsOf: folder.appending(path: named[0])) : nil
        }
        let startup = remembered("name").flatMap { String(data: $0, encoding: .utf8) } ?? "默认"
        var files = [(startup, first)]
        files += there.filter { $0.hasSuffix(".jsonc") && !$0.hasPrefix(".") }.sorted().map {
            (String($0.dropLast(".jsonc".count)), folder.appending(path: $0))
        }
        let chosen = remembered("current").flatMap { try? JSONDecoder().decode(Selection.self, from: $0) }?.name
        // One that was chosen and cannot be told is not taken for the first.
        let told = chosen != nil || !there.contains { $0.hasPrefix(".current-") }
        let current = files.contains { $0.0 == chosen } ? chosen : told ? startup : nil
        var kept = KeptProfiles()
        for (name, url) in files {
            let text = try? String(contentsOf: url, encoding: .utf8)
            if text == nil { kept.closed.insert(name) }
            let config = text.flatMap(ConfigText.parse)
            let modified = (try? manager.attributesOfItem(atPath: url.path))?[.modificationDate] as? Date
            let follow = config?["follow"]
            kept.profiles.append(ProfileInfo(
                current: name == current,
                follows: follow?["device"]?.stringValue.map { FollowSource(device: $0, profile: follow?["profile"]?.stringValue ?? "") },
                modifiedAtMs: modified.map { UInt64($0.timeIntervalSince1970 * 1000) }, name: name,
                source: config?["managed"]?["url"]?.stringValue, startup: name == startup))
        }
        return kept
    }
}
