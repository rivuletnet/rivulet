import Foundation
import RivuletControlBase

/// The expiry of node subscriptions as notifications the system shows by itself, whether the
/// kernel or the app runs then: nothing wakes for them. On the Mac they are scheduled whenever
/// the kernel says anew when the subscriptions end; the iOS network extension does it when the
/// VPN stops and takes them back when it starts. Each subscription is reminded of twice for each
/// expiry, when it is near and when it has passed, with the key and the words of the kernel's
/// attention item for the same moment, which takes its place once the kernel has it. How long
/// ahead is the kernel's.
public enum SubscriptionReminders {
    /// When a subscription ends, as the kernel knows it.
    public struct Expiry: Equatable, Sendable {
        public var name: String
        public var expireMs: UInt64
        /// How long before that it expires soon.
        public var aheadMs: UInt64?
        /// It is the provider the whole configuration follows.
        public var managed: Bool

        public init(name: String, expireMs: UInt64, aheadMs: UInt64?, managed: Bool = false) {
            self.name = name
            self.expireMs = expireMs
            self.aheadMs = aheadMs
            self.managed = managed
        }

        /// `expire` as a provider reported it, in seconds; nil without one.
        public init?(name: String, expire: UInt64?, aheadMs: UInt64?, managed: Bool = false) {
            guard let expire, expire > 0, expire < UInt64.max / 1000 else { return nil }
            self.init(name: name, expireMs: expire * 1000, aheadMs: aheadMs, managed: managed)
        }
    }

    public struct Reminder: Equatable, Sendable {
        public var expireMs: UInt64
        public var atMs: UInt64
        public var notification: PostedNotification
    }

    /// What the notifications about an expiry are named by: the item's kind, then the subscription.
    static let prefixes = ["subscription_expiring:", "subscription_expired:"]
    /// Whether the notification `id` is about an expiry: that goes on while no kernel runs.
    public static func about(_ id: String) -> Bool { prefixes.contains { id.hasPrefix($0) } }

    /// What to schedule at `now`: for each expiry ahead, that it is near, unless it is already
    /// and the kernel has told so, and that it has passed.
    static func plan(_ expiries: [Expiry], now: UInt64) -> [Reminder] {
        expiries.filter { $0.expireMs > now }.flatMap { e in
            let data = AttentionSubscriptionExpiry(expireMs: e.expireMs, managed: e.managed, subscription: e.name)
            var out = [reminder(.subscriptionExpired(data), .connectivity, data, at: e.expireMs)]
            if let ahead = e.aheadMs, e.expireMs > ahead, e.expireMs - ahead > now {
                out.insert(reminder(.subscriptionExpiring(data), .needsAction, data, at: e.expireMs - ahead), at: 0)
            }
            return out
        }
    }

    /// How long until just before the next of them is due, a day at most; nil without one.
    public static func untilNext(_ expiries: [Expiry], now: UInt64) -> UInt64? {
        plan(expiries, now: now + 60_000).map(\.atMs).min().map { min($0 - now - 30_000, 86_400_000) }
    }

    private static func reminder(
        _ payload: AttentionItem.Payload, _ level: AttentionLevel, _ data: AttentionSubscriptionExpiry, at ms: UInt64
    ) -> Reminder {
        // As the kernel will give it then.
        let item = AttentionItem(
            payload: payload, conclusionLevel: .needsYou, key: "\(payload.kind):\(data.subscription)", level: level, sinceMs: ms,
            text: "conclusion.\(payload.kind)", updatedMs: ms)
        let words = AttentionWords.of(item)
        var info = [PostedNotification.sinceKey: String(PostedNotification.reminderSince)]
        if let target = Attention.Action.target(item) { info[PostedNotification.targetKey] = target.encoded }
        return Reminder(
            expireMs: data.expireMs, atMs: ms,
            notification: PostedNotification(
                id: item.key, title: words.title(), body: words.body, level: NotificationLevel.of(level), sound: true,
                category: nil, thread: NotificationTopic.subscriptions.rawValue, userInfo: info))
    }

    /// Takes back every reminder: their switch was turned off.
    @MainActor
    public static func cancel(_ center: any NotificationCenterClient, _ defaults: UserDefaults) async {
        var ledger = Ledger(defaults)
        _ = ledger.schedule([], now: UInt64(Date().timeIntervalSince1970 * 1000))
        await center.unschedule(prefixes)
    }

    /// The reminders scheduled, by identifier, and when each comes; one that came was told, even
    /// when the user has cleared it since.
    struct Ledger {
        private struct Entry: Equatable {
            var expireMs: UInt64
            var atMs: UInt64
        }
        private static let key = "subscriptionReminders"
        /// How long one that came is kept.
        private static let keptMs: UInt64 = 366 * 86_400_000
        private let defaults: UserDefaults

        init(_ defaults: UserDefaults) { self.defaults = defaults }

        /// Read each time: on iOS the app and the extension share it.
        private var entries: [String: Entry]? {
            defaults.dictionary(forKey: Self.key)?.compactMapValues { value in
                guard let two = value as? [NSNumber], two.count == 2 else { return nil }
                return Entry(expireMs: two[0].uint64Value, atMs: two[1].uint64Value)
            }
        }

        /// Whether a reminder told of the expiry `item` is about.
        func told(_ item: AttentionItem, now: UInt64) -> Bool {
            switch item.payload {
            case .subscriptionExpiring(let s), .subscriptionExpired(let s):
                entries?[item.key].map { $0.expireMs == s.expireMs && $0.atMs <= now } ?? false
            default: false
            }
        }

        /// `plan` is what is ahead from now on; whether that is news.
        mutating func schedule(_ plan: [Reminder], now: UInt64) -> Bool {
            let old = entries
            var next = (old ?? [:]).filter { $0.value.atMs <= now && $0.value.atMs + Self.keptMs > now }
            for r in plan { next[r.notification.id] = Entry(expireMs: r.expireMs, atMs: r.atMs) }
            guard next != old else { return false }
            defaults.set(next.mapValues { [NSNumber(value: $0.expireMs), NSNumber(value: $0.atMs)] }, forKey: Self.key)
            return true
        }
    }
}
