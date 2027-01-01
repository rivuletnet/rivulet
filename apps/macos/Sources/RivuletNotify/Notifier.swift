import Foundation
import RivuletControlBase
import UserNotifications

/// A notification as the app hands it to the system. It has a sound when it asks something of
/// the user, an outage or what needs them; what only informs has none.
public struct PostedNotification: Equatable, Sendable {
    /// Its identifier: an attention item's key, `disconnected`, or the files received in a row.
    public var id: String
    public var title: String
    public var body: String
    public var level: NotificationLevel
    public var sound: Bool
    /// The category of its button (``Attention/Action/category``), if the kernel gave one.
    public var category: String?
    /// The topic it is grouped by in the notification list.
    public var thread: String
    public var userInfo: [String: String]

    public init(
        id: String, title: String, body: String, level: NotificationLevel, sound: Bool, category: String?,
        thread: String, userInfo: [String: String]
    ) {
        self.id = id
        self.title = title
        self.body = body
        self.level = level
        self.sound = sound
        self.category = category
        self.thread = thread
        self.userInfo = userInfo
    }

    /// `userInfo` keys.
    public static let sinceKey = "attentionSince"
    public static let actionKey = "action"
    /// The keys of its buttons' actions, in their order.
    public static let actionKeys = [actionKey, "other_action"]
    /// What a tap on it opens, when it opens something.
    public static let targetKey = "target"
    public static let revealKey = "reveal"
    /// The ``sinceKey`` of a reminder scheduled for the moment an item begins
    /// (``SubscriptionReminders``): the kernel has not said when it did.
    public static let reminderSince: UInt64 = 0
}

extension PostedNotification {
    /// It as the system takes it.
    public var content: UNNotificationContent {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.threadIdentifier = thread
        content.userInfo = userInfo
        if let category { content.categoryIdentifier = category }
        if sound { content.sound = .default }
        content.interruptionLevel =
            switch level {
            case .timeSensitive: .timeSensitive
            case .active: .active
            case .passive: .passive
            }
        return content
    }
}

/// The system's notification center, as the notifier uses it; the tests give a fake.
@MainActor
public protocol NotificationCenterClient: AnyObject {
    /// Shows `n`, replacing the one with its identifier.
    func add(_ n: PostedNotification)
    /// Has the system show `n` at `date`, whether the app runs then or not.
    func schedule(_ n: PostedNotification, at date: Date) async
    /// Takes back what is scheduled under identifiers that begin with one of `prefixes`.
    func unschedule(_ prefixes: [String]) async
    func remove(_ ids: [String])
    /// The attention items' notifications still shown: key to the `since_ms` they were
    /// raised at.
    func deliveredAttention() async -> [String: UInt64]
    /// Whether the notification with this identifier is still shown.
    func shows(_ id: String) async -> Bool
}

/// Turns the store's alerts into notifications. An attention item is shown once when the
/// kernel raises it, when it is not quiet and its topic is on, unless the app in use tells it; a newer reading replaces it
/// without a sound, and it is removed when the item ends. When the app connects, the
/// kernel's list is the truth: notifications of items no longer held are removed, and an
/// item not shown yet is shown only when it began within the last minute (``catchUpMs``,
/// the same rule as Android). What was shown is remembered across launches by key and
/// `since_ms`, so an item is never shown twice. A subscription's expiry may be told by a
/// reminder the system shows (``SubscriptionReminders``); the item for it then comes quietly.
@MainActor
public final class Notifier {
    let center: any NotificationCenterClient
    private let defaults: UserDefaults
    /// Whether the user's switch for a topic is on.
    private let allows: @MainActor (NotificationTopic) -> Bool
    /// A network's name by its identifier.
    private let networkName: @MainActor (String) -> String?
    /// Now, in milliseconds since the epoch.
    private let clock: @MainActor () -> UInt64
    /// Whether the app itself tells of what comes now (it is in use).
    private let toldInApp: @MainActor () -> Bool
    /// Key to the `since_ms` of each item shown.
    public private(set) var announced: [String: UInt64]
    /// Notification id to when the change it tells of was made.
    private var agents: [String: UInt64]
    /// Endpoint to the files told of that wait there.
    private var files: [String: FileTally] = [:]
    private var reminded: SubscriptionReminders.Ledger
    private var queue: AsyncStream<Alert>.Continuation?

    static let announcedKey = "announcedAttention"
    static let agentsKey = "announcedAgentChanges"
    static let disconnectedID = "disconnected"
    static let updateID = "update"
    /// The version of the app last told of.
    static let updateKey = "notifiedUpdate"
    /// How recently an item not shown yet began for the list on connecting to show it.
    static let catchUpMs: UInt64 = 60_000

    public init(
        center: any NotificationCenterClient, defaults: UserDefaults = .standard,
        allows: @escaping @MainActor (NotificationTopic) -> Bool,
        networkName: @escaping @MainActor (String) -> String? = { _ in nil },
        clock: @escaping @MainActor () -> UInt64 = { UInt64(Date().timeIntervalSince1970 * 1000) },
        toldInApp: @escaping @MainActor () -> Bool = { false }
    ) {
        self.center = center
        self.defaults = defaults
        self.allows = allows
        self.networkName = networkName
        self.clock = clock
        self.toldInApp = toldInApp
        let stored = defaults.dictionary(forKey: Self.announcedKey) ?? [:]
        announced = stored.compactMapValues { ($0 as? NSNumber)?.uint64Value }
        agents = (defaults.dictionary(forKey: Self.agentsKey) ?? [:]).compactMapValues { ($0 as? NSNumber)?.uint64Value }
        reminded = .init(defaults)
    }

    /// Handles alerts one after another, in the order they come.
    public func send(_ alert: Alert) {
        if queue == nil {
            let (stream, continuation) = AsyncStream.makeStream(of: Alert.self)
            queue = continuation
            Task { [weak self] in
                for await a in stream { await self?.handle(a) }
            }
        }
        queue?.yield(alert)
    }

    public func handle(_ alert: Alert) async {
        switch alert {
        case .attentionRaised(let item): await raised(item)
        case .attentionUpdated(let item): await updated(item)
        case .attentionResolved(let r): resolved(r.key)
        case .attentionListed(let items): await reconcile(items)
        case .agentChanges(let list): agentsChanged(list)
        case .disconnected(let reason):
            guard allows(.disconnect) else { return }
            center.add(PostedNotification(
                id: Self.disconnectedID, title: L("Rivulet 已断开"), body: reason, level: .active, sound: true, category: nil,
                thread: NotificationTopic.disconnect.rawValue, userInfo: [:]))
        case .reconnected:
            center.remove([Self.disconnectedID])
        case .subscriptionExpiries(let expiries): await remind(expiries)
        case .taildropReceived(let name, let from, let url):
            await fileCame(Self.savedID, name, from: from, size: 0, reveal: url.path) {
                "\($0.names) → \(url.deletingLastPathComponent().lastPathComponent)"
            }
        case .fileWaiting(let endpoint, let name, let from, let size):
            await fileCame(Self.waitingID(endpoint), name, from: from, size: size, reveal: "", body: \.body)
        case .filesTaken(let endpoint):
            files[Self.waitingID(endpoint)] = nil
            center.remove([Self.waitingID(endpoint)])
        case .updateReady(let version):
            guard allows(.update), !toldInApp(), defaults.string(forKey: Self.updateKey) != version else { return }
            defaults.set(version, forKey: Self.updateKey)
            center.add(PostedNotification(
                id: Self.updateID, title: TextTable.text(.message, "update.title"),
                body: TextTable.text(.message, "update.new", ["version": version]), level: .passive, sound: false, category: nil,
                thread: NotificationTopic.update.rawValue, userInfo: [PostedNotification.targetKey: Attention.Action.openUpdate.encoded]))
        case .updateGone:
            center.remove([Self.updateID])
        }
    }

    /// The notification of the files waiting at an endpoint.
    static func waitingID(_ endpoint: String) -> String { waitingPrefix + endpoint }
    public nonisolated static let waitingPrefix = "taildrop-"
    /// The notification of the files the app saved.
    static let savedID = "taildrop:saved"

    /// One notification for the files that come in a row: the first shows a banner, the others
    /// only bring it up to date; a new row counts on from the last one while that is still shown.
    private func fileCame(
        _ id: String, _ name: String, from: String?, size: UInt64, reveal: String, body: (FileTally) -> String
    ) async {
        guard allows(.taildrop) else { return }
        let now = clock()
        var tally = files[id] ?? FileTally()
        let quietly = tally.goesOn(now)
        if !quietly, tally.count > 0, !(await center.shows(id)) { tally = FileTally() }
        tally.add(name, from: from, size: size, at: now)
        files[id] = tally
        center.add(PostedNotification(
            id: id, title: tally.title(saved: false), body: body(tally), level: quietly ? .passive : .active, sound: false,
            category: nil, thread: NotificationTopic.taildrop.rawValue, userInfo: [PostedNotification.revealKey: reveal]))
    }

    private func raised(_ item: AttentionItem) async {
        guard let topic = NotificationTopic.of(item), allows(topic), announced[item.key] != item.sinceMs else { return }
        guard NotificationTopic.notifies(item) else { return }
        // A reminder may have told of it.
        let told = reminded.told(item, now: clock())
        if told, !(await center.shows(item.key)) { return }
        announced[item.key] = item.sinceMs
        save()
        if told { return center.add(notification(item, topic: topic, replacing: true)) }
        if toldInApp() { return }
        center.add(notification(item, topic: topic, replacing: false))
    }

    /// Has the system tell of the expiries ahead, in place of what was scheduled before: it
    /// does so whether the kernel or this app runs then.
    private func remind(_ expiries: [SubscriptionReminders.Expiry]) async {
        let now = clock()
        let plan = allows(.subscriptions) ? SubscriptionReminders.plan(expiries, now: now) : []
        guard reminded.schedule(plan, now: now) else { return }
        await center.unschedule(SubscriptionReminders.prefixes)
        for r in plan { await center.schedule(r.notification, at: Date(timeIntervalSince1970: Double(r.atMs) / 1000)) }
    }

    /// A newer reading of an item shown and still in the list replaces it quietly.
    private func updated(_ item: AttentionItem) async {
        guard announced[item.key] == item.sinceMs, let topic = NotificationTopic.of(item) else { return }
        guard await center.deliveredAttention()[item.key] == item.sinceMs else { return }
        center.add(notification(item, topic: topic, replacing: true))
    }

    private func resolved(_ key: String) {
        if announced.removeValue(forKey: key) != nil { save() }
        center.remove([key])
    }

    /// The kernel's list on connecting: what it no longer holds (or holds since another
    /// time) goes; what it still holds is brought up to date, quietly, and so is a reminder
    /// that came for it while the kernel did not run. An item not shown
    /// yet is shown when it began within the last minute, as a short gap (a reconnect, the
    /// app just opened) leaves it; older ones show under the mark only.
    private func reconcile(_ items: [AttentionItem]) async {
        let held = Dictionary(items.map { ($0.key, $0) }, uniquingKeysWith: { a, _ in a })
        let shown = await center.deliveredAttention()
        let current = shown.filter { key, since in
            since == held[key]?.sinceMs || since == PostedNotification.reminderSince && held[key] != nil
        }
        let stale = shown.keys.filter { current[$0] == nil }.sorted()
        if !stale.isEmpty { center.remove(stale) }
        var kept = announced.filter { held[$0.key]?.sinceMs == $0.value }
        for key in current.keys {
            guard let item = held[key], let topic = NotificationTopic.of(item) else { continue }
            kept[key] = item.sinceMs
            center.add(notification(item, topic: topic, replacing: true))
        }
        if kept != announced {
            announced = kept
            save()
        }
        let now = clock()
        for item in items where item.sinceMs + Self.catchUpMs >= now { await raised(item) }
    }

    /// One notification for each agent's changes in a row: the first of them shows a banner,
    /// those that follow within a minute only bring it up to date. It goes when the kernel no
    /// longer lists them: undone, changed again by someone, or an hour old.
    private func agentsChanged(_ list: [AgentNotice]) {
        let held = Set(list.map(\.attention.id))
        let gone = agents.keys.filter { !held.contains($0) }.sorted()
        if !gone.isEmpty { center.remove(gone) }
        var next = agents.filter { held.contains($0.key) }
        let now = clock()
        let quietly = toldInApp()
        for notice in list {
            let id = notice.attention.id
            // By the last change: one more is news again.
            let last = agents[id]
            guard last != notice.atMs else { continue }
            next[id] = notice.atMs
            guard !quietly, notice.atMs + Self.catchUpMs >= now else { continue }
            let again = last.map { $0 + Self.catchUpMs >= notice.atMs } ?? false
            let button = notice.attention.action
            var info = [PostedNotification.targetKey: notice.target.encoded]
            if let button { info[PostedNotification.actionKey] = button.encoded }
            center.add(PostedNotification(
                id: id, title: notice.attention.text, body: notice.attention.detail ?? "", level: again ? .passive : .active,
                sound: false, category: button?.category, thread: "agent", userInfo: info))
        }
        guard next != agents else { return }
        agents = next
        defaults.set(next.mapValues { NSNumber(value: $0) }, forKey: Self.agentsKey)
    }

    func notification(_ item: AttentionItem, topic: NotificationTopic, replacing: Bool) -> PostedNotification {
        let words = AttentionWords.of(item)
        // Who looks at this device is in the title.
        let body = topic == .devices ? "" : words.body
        // Its buttons, the main one first, and what a tap opens.
        let buttons = Attention.Action.of(item)
        var info = [PostedNotification.sinceKey: String(item.sinceMs)]
        for (key, button) in zip(PostedNotification.actionKeys, buttons) { info[key] = button.encoded }
        if let target = Attention.Action.target(item) { info[PostedNotification.targetKey] = target.encoded }
        return PostedNotification(
            id: item.key, title: words.title(networkName: networkName), body: body,
            level: replacing ? .passive : NotificationLevel.of(item.level), sound: !replacing && item.conclusionLevel == .needsYou,
            category: Attention.Action.category(buttons), thread: topic.rawValue, userInfo: info)
    }

    private func save() {
        defaults.set(announced.mapValues { NSNumber(value: $0) }, forKey: Self.announcedKey)
    }
}

/// The system's notification center. Needs the app's bundle; `swift run` has none.
@MainActor
public final class SystemNotificationCenter: NotificationCenterClient {
    public nonisolated static var available: Bool {
        Bundle.main.bundleIdentifier != nil && Bundle.main.bundleURL.pathExtension == "app"
    }
    /// The action identifiers of a category's buttons.
    public nonisolated static let buttonIDs = ["act", "other"]

    /// `categories` are the buttons the notifications of the whole app may have; without any
    /// what the app registered stays.
    public init(categories: [(id: String, titles: [String])] = []) {
        guard !categories.isEmpty else { return }
        let categories = categories.map { c in
            UNNotificationCategory(
                identifier: c.id, actions: zip(Self.buttonIDs, c.titles).map { UNNotificationAction(identifier: $0, title: $1) },
                intentIdentifiers: [])
        }
        UNUserNotificationCenter.current().setNotificationCategories(Set(categories))
    }

    public func add(_ n: PostedNotification) {
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: n.id, content: n.content, trigger: nil))
    }

    public func schedule(_ n: PostedNotification, at date: Date) async {
        let when = Calendar.current.dateComponents([.timeZone, .year, .month, .day, .hour, .minute, .second], from: date)
        try? await UNUserNotificationCenter.current().add(UNNotificationRequest(
            identifier: n.id, content: n.content, trigger: UNCalendarNotificationTrigger(dateMatching: when, repeats: false)))
    }

    public func unschedule(_ prefixes: [String]) async {
        let center = UNUserNotificationCenter.current()
        let pending = await center.pendingNotificationRequests().map(\.identifier).filter { id in prefixes.contains { id.hasPrefix($0) } }
        if !pending.isEmpty { center.removePendingNotificationRequests(withIdentifiers: pending) }
    }

    public func remove(_ ids: [String]) {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: ids)
    }

    public func deliveredAttention() async -> [String: UInt64] {
        let shown = await UNUserNotificationCenter.current().deliveredNotifications()
        var out: [String: UInt64] = [:]
        for n in shown {
            if let s = n.request.content.userInfo[PostedNotification.sinceKey] as? String, let since = UInt64(s) {
                out[n.request.identifier] = since
            }
        }
        return out
    }

    public func shows(_ id: String) async -> Bool {
        await UNUserNotificationCenter.current().deliveredNotifications().contains { $0.request.identifier == id }
    }
}
