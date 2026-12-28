import SwiftUI

#if os(macOS)
package typealias PlatformFont = NSFont
#else
package typealias PlatformFont = UIFont
#endif

/// Keep external names on one line and leave the trailing column intact.
/// Actions always use the full name, including when two labels abbreviate alike.
@MainActor
package enum MenuText {
    /// The font a menu writes in; on the phone a button's, before it grows with the text size,
    /// for a name must not get shorter as the letters get larger.
    package static var font: PlatformFont {
        #if os(macOS)
        .menuFont(ofSize: 0)
        #else
        .systemFont(ofSize: 15, weight: .medium)
        #endif
    }

    package static func fitting(_ value: String, width: CGFloat = 320, font: PlatformFont = Self.font) -> String {
        guard !value.isEmpty else { return "" }
        let line = value.components(separatedBy: .controlCharacters).joined(separator: " ")
        let attributes: [NSAttributedString.Key: Any] = [.font: font]
        func fits(_ text: String) -> Bool {
            (text as NSString).size(withAttributes: attributes).width <= width
        }
        if fits(line) { return line }
        func abbreviated(_ count: Int) -> String {
            String(line.prefix((count + 1) / 2)) + "…" + line.suffix(count / 2)
        }
        var lo = 0
        var hi = line.count
        while lo + 1 < hi {
            let mid = (lo + hi) / 2
            if fits(abbreviated(mid)) { lo = mid } else { hi = mid }
        }
        return abbreviated(lo)
    }
}
