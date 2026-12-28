import Foundation
import RivuletControl

package enum InsightInterval {
    package static let hour: UInt64 = 3_600_000

    package static func ms(_ date: Date) -> UInt64 {
        UInt64(max(0, date.timeIntervalSince1970 * 1000))
    }
}
