import Foundation
@testable import RivuletNotify
import Testing

/// The expiry reminders the iOS network extension schedules: the kernel's keys, words, lead and levels,
/// nothing for what is past.
@Suite struct SubscriptionRemindersTests {
    /// The kernel's lead: three days.
    static let ahead: UInt64 = 3 * 86_400_000

    static func subscription(_ name: String, expire: UInt64, ahead: UInt64? = ahead) -> SubscriptionReminders.Expiry {
        .init(name: name, expireMs: expire * 1000, aheadMs: ahead)
    }

    /// Noon UTC on 14 December 2026.
    static let expire: UInt64 = 1_797_249_600
    static let day: UInt64 = 86_400_000

    @Test func remindsAsFarAheadAsTheKernelSaysAndAtTheExpiry() {
        let now = Self.expire * 1000 - 10 * Self.day
        let plan = SubscriptionReminders.plan([Self.subscription("机场A", expire: Self.expire)], now: now)
        #expect(plan.map(\.notification.id) == ["subscription_expiring:机场A", "subscription_expired:机场A"])
        #expect(plan.map(\.atMs) == [Self.expire * 1000 - 3 * Self.day, Self.expire * 1000])
        #expect(plan.map(\.notification.title) == ["订阅 机场A 快到期", "订阅 机场A 已到期"])
        #expect(plan.map(\.notification.body) == ["12月14日到期", "12月14日到期 · 节点可能连不上"])
        // Both ask for something.
        #expect(plan.allSatisfy { $0.notification.sound })
        #expect(plan.map(\.notification.level) == [.active, .timeSensitive])
        #expect(plan.allSatisfy { $0.notification.userInfo[PostedNotification.targetKey] == "subscription:机场A" })
        // The lead is the kernel's; without it, only at the expiry.
        #expect(SubscriptionReminders.plan([Self.subscription("a", expire: Self.expire, ahead: Self.day)], now: now).first?.atMs == Self.expire * 1000 - Self.day)
        #expect(SubscriptionReminders.plan([Self.subscription("a", expire: Self.expire, ahead: nil)], now: now).map(\.notification.id) == ["subscription_expired:a"])
    }

    @Test func theProviderAConfigurationFollowsOpensTheConfiguration() {
        let now = Self.expire * 1000 - 10 * Self.day
        let followed = SubscriptionReminders.Expiry(name: "机场A", expire: Self.expire, aheadMs: Self.ahead, managed: true)
        let plan = SubscriptionReminders.plan([followed].compactMap { $0 }, now: now)
        #expect(plan.map(\.notification.title) == ["订阅 机场A 快到期", "订阅 机场A 已到期"])
        #expect(plan.allSatisfy { $0.notification.userInfo[PostedNotification.targetKey] == "provider" })
        #expect(SubscriptionReminders.Expiry(name: "a", expire: 0, aheadMs: nil) == nil)
    }

    /// Asked anew shortly before one is due, and not again for that one.
    @Test func readsAgainBeforeTheNextIsDue() {
        let one = [Self.subscription("a", expire: Self.expire)]
        let near = Self.expire * 1000 - Self.ahead
        #expect(SubscriptionReminders.untilNext(one, now: near - 3_600_000) == 3_570_000)
        #expect(SubscriptionReminders.untilNext(one, now: near - 30_000) == Self.day)
        #expect(SubscriptionReminders.untilNext(one, now: Self.expire * 1000) == nil)
    }

    /// That it is near, the kernel has told when it is.
    @Test func onlyWhatIsAhead() {
        for left in [Self.day, 3 * Self.day] {
            #expect(SubscriptionReminders.plan([Self.subscription("a", expire: Self.expire)], now: Self.expire * 1000 - left)
                .map(\.notification.id) == ["subscription_expired:a"])
        }
        #expect(SubscriptionReminders.plan([Self.subscription("a", expire: Self.expire)], now: Self.expire * 1000).isEmpty)
    }
}
