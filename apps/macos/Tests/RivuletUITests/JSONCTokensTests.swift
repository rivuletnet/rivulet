import Foundation
import Testing

@testable import RivuletKit

struct JSONCTokensTests {
    /// The two slashes of an address do not begin a comment; quotes in a comment are no string.
    @Test func anAddressIsNoComment() {
        let text = """
            { // the "first" one
              "url": "https://example.com/a?b=\\"c\\"//d", /* 12 */
              "port": 443
            }
            """
        var found: [String] = []
        JSONCTokens.each(in: text) { kind, range in found.append("\(kind) \((text as NSString).substring(with: range))") }
        #expect(found == [
            #"comment // the "first" one"#, #"key "url""#, #"string "https://example.com/a?b=\"c\"//d""#, "comment /* 12 */",
            #"key "port""#, "literal 443",
        ])
    }
}
