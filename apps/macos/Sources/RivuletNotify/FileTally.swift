import Foundation

/// Files that arrived one after another, told as one notification that counts them: a
/// minute without another one ends the row.
public struct FileTally: Equatable, Sendable {
    public private(set) var count = 0
    /// The last one's name, as it was sent or saved.
    public private(set) var name = ""
    private var bytes: UInt64 = 0
    private var senders: Set<String> = []
    private var lastMs: UInt64 = 0

    /// How long after a file the next one still belongs to it.
    static let rowMs: UInt64 = 60_000

    public init() {}

    /// Whether a file at `nowMs` belongs to these.
    public func goesOn(_ nowMs: UInt64) -> Bool {
        count > 0 && nowMs < lastMs + Self.rowMs
    }

    public mutating func add(_ name: String, from sender: String?, size: UInt64, at nowMs: UInt64) {
        count += 1
        bytes += size
        lastMs = nowMs
        self.name = name
        senders.insert(sender.map(Self.short) ?? "")
    }

    /// `收到来自 mac 的 3 个文件`, and once saved `来自 mac 的 3 个文件已存好`.
    public func title(saved: Bool) -> String {
        let files = count == 1 ? L("文件") : RivuletLanguage.current.count(.files, count)
        var all = files
        if senders.count == 1, let sender = senders.first, !sender.isEmpty { all = L("来自 %@ 的%@", sender, files) }
        return saved ? L("%@已存好", all).trimmingCharacters(in: .whitespaces) : L("收到%@", all)
    }

    /// `photo.jpg`, `photo.jpg 等`.
    var names: String { count == 1 ? name : L("%@ 等", name) }

    /// `photo.jpg · 2.40 MB`, `photo.jpg 等 · 12.1 MB`.
    public var body: String { "\(names) · \(Format.bytes(Double(bytes)))" }

    /// A tailnet name's first part: `mac.tailnet.ts.net` → `mac`.
    private static func short(_ name: String) -> String {
        name.split(separator: ".", maxSplits: 1).first.map(String.init) ?? name
    }
}
