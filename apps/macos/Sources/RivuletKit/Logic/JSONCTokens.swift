import Foundation

/// The parts of a configuration's text an editor colours.
public enum JSONCTokens {
    public enum Kind: Sendable { case comment, key, string, literal }

    // Whole strings are matched before comment markers: an address or an escaped quote inside
    // a value never turns the rest of the line into a comment.
    private static let pattern = try? NSRegularExpression(
        pattern: #"(//[^\n\r]*|/\*[\s\S]*?\*/)|("(?:[^"\\]|\\.)*")(\s*:)?|(-?\b\d+(\.\d+)?\b|\btrue\b|\bfalse\b|\bnull\b)"#)

    public static func each(in text: String, _ found: (Kind, NSRange) -> Void) {
        pattern?.enumerateMatches(in: text, range: NSRange(location: 0, length: (text as NSString).length)) { match, _, _ in
            guard let match else { return }
            let string = match.range(at: 2)
            if match.range(at: 1).location != NSNotFound {
                found(.comment, match.range)
            } else if string.location == NSNotFound {
                found(.literal, match.range)
            } else {
                found(match.range(at: 3).location != NSNotFound ? .key : .string, string)
            }
        }
    }
}
