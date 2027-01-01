import Foundation
import RivuletControl

/// An `http(s)://` address as it is typed or pasted, wherever one is asked for.
package enum WebAddress {
    /// The address `input` is, trimmed; one that starts with a domain name gets its `https://`,
    /// and what was mistyped after `http` is put right. Nil for anything else: a node's link, a
    /// configuration, an IP address, which may as well be `http://`.
    package static func complete(_ input: String) -> String? {
        let s = trimmed(input)
        if isWhole(s) { return s }
        if let start = start(s), start.isWeb, isWhole(start.scheme + "://" + start.rest) { return start.scheme + "://" + start.rest }
        let domain = #/(?:[\p{L}\p{N}](?:[\p{L}\p{N}-]*[\p{L}\p{N}])?\.)+(?:\p{L}{2,}|xn--[a-z0-9-]+)(?::\d{1,5})?(?:[/?#]\S*)?/#.ignoresCase()
        return s.wholeMatch(of: domain) != nil ? "https://" + s : nil
    }

    /// What keeps `input` from being an address, while there is something to say: nothing of one
    /// that is only begun.
    package static func problem(_ input: String) -> String? {
        let s = trimmed(input)
        guard complete(s) == nil, !["https://", "http://"].contains(where: { $0.hasPrefix(s.lowercased()) }) else { return nil }
        if s.contains(where: \.isWhitespace) { return L("地址里有空格或换行") }
        if startsWithIP(s) { return L("缺开头的 https:// 或 http://") }
        guard let start = start(s), start.isWeb || start.isNearlyWeb || s.contains("://") else { return TextTable.text(.reason, "import.invalid_url") }
        guard start.isWeb else { return L("开头要是 https:// 或 http://") }
        return start.rest.isEmpty || "/?".contains(start.rest.first!) ? noHost : L("地址写得不对")
    }

    /// ``problem(_:)`` of what can only be meant as an address, where a node's link or a whole
    /// configuration may stand too.
    package static func broken(_ input: String) -> String? {
        let s = trimmed(input), start = start(s)
        guard !s.contains(where: \.isWhitespace), start?.isWeb == true || start?.isNearlyWeb == true || startsWithIP(s), complete(s) == nil else { return nil }
        return problem(s) ?? noHost
    }

    private static let noHost = L("https:// 后面缺域名")

    /// What stands before and after `://`, however that was mistyped.
    private struct Start {
        let scheme: String
        let rest: String

        var isWeb: Bool { ["http", "https"].contains(scheme.lowercased()) }
        /// `htp`, `ttps`, `httsp`: one mistake away.
        var isNearlyWeb: Bool { ["http", "https"].contains { Self.near(Array(scheme.lowercased()), Array($0)) } }

        /// Whether one letter more, less or other, or two swapped, makes one the other.
        private static func near(_ a: [Character], _ b: [Character]) -> Bool {
            let head = zip(a, b).prefix { $0 == $1 }.count
            let tail = min(zip(a.reversed(), b.reversed()).prefix { $0 == $1 }.count, min(a.count, b.count) - head)
            let (x, y) = (a[head..<(a.count - tail)], b[head..<(b.count - tail)])
            return max(x.count, y.count) <= 1 || x.count == 2 && Array(x) == y.reversed()
        }
    }

    private static func start(_ s: String) -> Start? {
        s.wholeMatch(of: #/([a-z][a-z0-9+.\-]*)(?:[:;：；][/／\\]{0,2}|[/／\\]{2})(\S*)/#.ignoresCase()).map { Start(scheme: String($0.1), rest: String($0.2)) }
    }

    private static func isWhole(_ s: String) -> Bool {
        s.wholeMatch(of: #/https?://(?:[^\s/?#@]*@)?(?:\[[0-9a-f:.]+\]|[^\s/?#@:\[\]]+)(?::\d{1,5})?(?:[/?#]\S*)?/#.ignoresCase()) != nil
    }

    private static func startsWithIP(_ s: String) -> Bool {
        s.wholeMatch(of: #/(?:\d{1,3}(?:\.\d{1,3}){3}|\[[0-9a-f:.]+\]|localhost)(?::\d{1,5})?(?:[/?#]\S*)?/#.ignoresCase()) != nil
    }

    private static func trimmed(_ s: String) -> String { s.trimmingCharacters(in: .whitespacesAndNewlines) }
}
