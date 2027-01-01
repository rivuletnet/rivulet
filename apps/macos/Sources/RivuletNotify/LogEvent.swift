import Foundation
import RivuletControlBase

/// A kernel log line as the page shows it: its kind, a sentence in Chinese with the objects
/// it names, and its fields in Chinese. Read from the event the line carries (`LogEntry.event`,
/// the same event `events.subscribe` sends); a line without one stays as the kernel wrote
/// it, of kind `other`. Every event kind has its sentence here: the switch has no default,
/// and `LogEventsTests` renders a sample of each kind the schema lists.
public struct LogEvent: Equatable, Sendable {
    public enum Kind: String, CaseIterable, Sendable {
        case config, node, ruleSet, tailscale, dns, system, other

        public var title: String {
            switch self {
            case .config: L("配置")
            case .node: L("%@和%@", TextTable.text(.objectKind, "node"), TextTable.text(.objectKind, "group"))
            case .ruleSet: TextTable.text(.objectKind, "rule_set")
            case .tailscale: "Tailscale"
            case .dns: "DNS"
            case .system: L("系统和服务")
            case .other: L("其他")
            }
        }

        public var glyph: Glyph {
            switch self {
            case .config: AppObject.config.glyph
            case .node: AppObject.node.glyph
            case .ruleSet: AppObject.ruleSet.glyph
            case .tailscale: AppObject.tailscale.glyph
            case .dns: AppObject.dns.glyph
            case .system: "gearshape"
            case .other: "text.alignleft"
            }
        }
    }

    /// An object a line names, which the page can open.
    public enum Link: Hashable, Sendable {
        /// A node or a group: an outbound by tag.
        case outbound(String)
        case service(String)
        case ruleSet(String)
        /// A network by its identifier.
        case network(String)
        /// A Tailscale device by name.
        case peer(String)
    }

    public enum Part: Equatable, Sendable {
        case text(String)
        case link(String, Link)

        public var text: String {
            switch self {
            case .text(let t), .link(let t, _): t
            }
        }
    }

    public struct Field: Equatable, Sendable {
        public var label: String
        public var value: String

        public init(label: String, value: String) {
            self.label = label
            self.value = value
        }
    }

    public var kind: Kind
    public var parts: [Part]
    public var fields: [Field]

    public var text: String { parts.map(\.text).joined() }
    public var links: [Link] {
        parts.compactMap { if case .link(_, let l) = $0 { l } else { nil } }
    }

    public init(kind: Kind, parts: [Part], fields: [Field] = []) {
        self.kind = kind
        self.parts = parts
        self.fields = fields
    }

    // MARK: Words

    package static func out(_ tag: String) -> Part { .link(tag, .outbound(tag)) }

    package static func ruleSet(_ tag: String) -> Part { .link(tag, .ruleSet(tag)) }

    package static func f(_ pairs: (String, String?)...) -> [Field] {
        pairs.compactMap { label, value in
            guard let value, !value.isEmpty else { return nil }
            return Field(label: label, value: value)
        }
    }

    /// A stage's word: `建连`, `握手`.
    package static func stage(_ raw: String) -> String { TextTable.text(.stage, raw) }

    package static func bytes(_ n: UInt64) -> String { Format.bytes(Double(n)) }

    /// `1 小时 2 分`, `1 小时`, `3 分`, `40 秒`.
    package static func duration(_ ms: UInt64) -> String {
        let s = Int(ms / 1000)
        if s >= 3600 { return s % 3600 < 60 ? L("%@ 小时", s / 3600) : L("%@ 小时 %@ 分", s / 3600, s % 3600 / 60) }
        if s >= 60 { return L("%@ 分", s / 60) }
        return L("%@ 秒", s)
    }

    package static func reason(_ code: ReasonCode?, _ params: [String: JSONValue]?, _ message: String) -> String {
        ReasonText.text(code, params, message: message)
    }
}
