/// Reading the text table (`Text.gen.swift`, apps/text.toml): a phrase by its family
/// and key, filled. Every word of a concept the kernel names comes from here.
extension TextTable {
    public enum Family: Sendable {
        case reason, next, event, conclusion, attention, level, action, button, stage, problem, problemState, leg, objectKind, conclusionEnd, word, message

        public var phrases: [String: String] {
            switch self {
            case .reason: TextTable.reason
            case .next: TextTable.next
            case .event: TextTable.event
            case .conclusion: TextTable.conclusion
            case .attention: TextTable.attention
            case .level: TextTable.level
            case .action: TextTable.action
            case .button: TextTable.button
            case .stage: TextTable.stage
            case .problem: TextTable.problem
            case .problemState: TextTable.problemState
            case .leg: TextTable.leg
            case .objectKind: TextTable.objectKind
            case .conclusionEnd: TextTable.conclusionEnd
            case .word: TextTable.word
            case .message: TextTable.message
            }
        }
    }

    /// The phrase of `key` in `family`, filled from `args`; nil when the table has no such key.
    public static func phrase(_ family: Family, _ key: String, _ args: [String: String] = [:]) -> String? {
        family.phrases[key].map { fill($0, args) }
    }

    /// The phrase of `key` in `family`, filled from `args`; the key itself when the table
    /// has none (a value newer than this app).
    public static func text(_ family: Family, _ key: String, _ args: [String: String] = [:]) -> String {
        phrase(family, key, args) ?? key
    }
}
