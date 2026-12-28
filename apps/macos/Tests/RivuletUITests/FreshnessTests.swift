import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// What was checked is up to date, also when it had not changed; a check that failed is none.
@Suite struct FreshnessTests {
    @Test func onlyCachedRefusalsAreQuiet() {
        let now = Date(timeIntervalSince1970: 6 * 86400 + 1)
        #expect(cachedDownload(.downloadNotFound, updated: 1000, now: now) == "服务器拒绝了请求，仍在用 6 天前的内容")
        #expect(cachedDownload(.downloadRefused, updated: nil, now: now) == nil)
        #expect(cachedDownload(.downloadBusy, updated: 1000, now: now) == nil)
    }

    @Test func aCheckThatBroughtNothingNewCounts() {
        func source(checked: UInt64?, error: String? = nil) -> UInt64? {
            SubscriptionStatus(checkedMs: checked, error: error, name: "机场", nodes: 3, skipped: [], type: .remote, updatedMs: 10).currentMs
        }
        #expect(source(checked: 90) == 90)
        #expect(source(checked: 90, error: "timed out") == 10)
        #expect(source(checked: nil) == 10)
        #expect(ManagedStatus(checkedAtMs: 90, source: "https://a.example/s", updatedAtMs: 10).currentMs == 90)
        #expect(ProfileInfo(checkedAtMs: 90, current: false, name: "机场", updatedAtMs: 10).currentMs == 90)
        #expect(ProfileInfo(current: false, name: "机场", updatedAtMs: 10).currentMs == 10)
    }
}
