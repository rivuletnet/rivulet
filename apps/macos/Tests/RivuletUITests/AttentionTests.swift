import Foundation
import RivuletControl
@testable import RivuletKit
@testable import RivuletNotify
import Testing

/// Notifications of attention items: one sentence pair per kind, the user's switches, quiet
/// items, replacing, removing and agreeing with the kernel's list.
@MainActor @Suite struct AttentionTests {
    /// Each kind: its data, the notification's title and body, and its switch when the
    /// kernel says it needs the user.
    static let kinds: [(kind: String, data: String, title: String, body: String, topic: NotificationTopic)] = [
        ("node_down", #"{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}"#,
         "hk 连不上", "12 秒内 4 次握手失败", .nodes),
        ("group_down", #"{"group":"auto","members":3,"failed_members":3}"#,
         "auto 的节点都连不上", "3/3 个成员探测失败", .nodes),
        ("local_network_slow", #"{"network":"home","stage":"connect","median_ms":380,"reference_median_ms":40,"cellular_median_ms":60}"#,
         "家里 变慢", "建连 380 ms，平时 40 ms · 蜂窝平时 60 ms", .network),
        ("service_down", #"{"network":"home","service":"youtube","outbounds":["hk","jp"],"failure_rate":0.75}"#,
         "youtube（旧分类） 失败变多", "经 2 个出口 75% 失败", .network),
        ("capture_external", #"{"which":"tun"}"#, "TUN 被别的程序改了", "流量不再经过 Rivulet", .capture),
        // Noon UTC: the same day in any zone the tests run in.
        ("subscription_expiring", #"{"subscription":"机场A","expire_ms":1797249600000}"#,
         "订阅 机场A 快到期", "12月14日到期", .subscriptions),
        ("subscription_expired", #"{"subscription":"机场A","expire_ms":1797249600000}"#,
         "订阅 机场A 已到期", "12月14日到期 · 节点可能连不上", .subscriptions),
        ("subscription_quota_low", #"{"subscription":"机场A","used_bytes":102005473280,"total_bytes":107374182400}"#,
         "订阅 机场A 流量快用完", "剩 5.00 GB · 已用 95.0 GB / 100 GB", .subscriptions),
        ("subscription_used_up", #"{"subscription":"机场A","used_bytes":107374182400,"total_bytes":107374182400}"#,
         "订阅 机场A 流量已用完", "已用 100 GB / 100 GB", .subscriptions),
        ("rule_set_empty", #"{"rule_set":"ads","category":"timeout"}"#,
         "规则集 ads 为空", "下载超时", .ruleSets),
        ("tailscale_needs_login", #"{"endpoint":"ts","login_url":"https://login.example/a"}"#,
         "Tailscale ts 需要登录", "登录前连不上 tailnet 里的设备", .tailscale),
        ("tailscale_needs_approval", #"{"endpoint":"ts"}"#,
         "Tailscale ts 等待管理员批准", "批准前连不上 tailnet 里的设备", .tailscale),
        ("managed_failed", #"{"host":"provider.example","category":"http"}"#,
         "配置更新失败", "provider.example · 下载中断 · 再试一次", .subscriptions),
        ("node_slow", #"{"network":"home","outbound":"hk","states":["slower"],"stage":"tls","median_ms":420,"reference_median_ms":180}"#,
         "hk 变慢", "握手 420 ms，平时 180 ms", .nodes),
        ("local_network_failing", #"{"network":"home","failure_rate":0.4}"#, "家里 失败变多", "40% 失败", .network),
        ("dns_slow", #"{"network":"home","servers":["dhcp"],"median_ms":420,"reference_median_ms":18}"#,
         "家里 的 DNS 变慢", "dhcp 420 ms，平时 18 ms", .network),
        ("dns_failing", #"{"network":"home","servers":["dhcp"],"failure_rate":0.9}"#,
         "家里 的 DNS 不回应", "dhcp · 90% 没有回应", .network),
        ("flow_limit", #"{"limit":4096}"#, "连接数一直满", "上限 4096 个，新连接被拒", .network),
        ("state_not_saved", #"{"stores":["timeline","insight"]}"#, "状态文件一直写不进去", "时间线、网络洞察", .network),
        ("captive_portal", #"{"portal":"http://login.wifi/"}"#, "需要网页登录", "http://login.wifi/", .network),
        ("change_left", #"{"device":"d1","name":"书房的 Mac","change":3,"rules":2}"#, "书房的 Mac 的改动没能退回", "改了 2 条规则", .network),
    ]

    /// Whether this test knows `payload`'s kind; the switch makes a new kind a compile error
    /// here until it has a row above.
    static func known(_ payload: AttentionItem.Payload) -> Bool {
        switch payload {
        case .deviceViewing: true  // a notice, not a fault: FollowTests
        case .nodeDown, .groupDown, .localNetworkSlow, .serviceDown, .nodeSlow, .captureExternal, .subscriptionExpiring, .subscriptionExpired,
            .subscriptionQuotaLow, .subscriptionUsedUp, .ruleSetEmpty, .tailscaleNeedsLogin, .tailscaleNeedsApproval, .managedFailed,
            .captivePortal, .localNetworkFailing, .dnsSlow, .dnsFailing, .flowLimit, .stateNotSaved, .changeLeft:
            true
        case .unknown: false
        }
    }

    static func item(
        _ kind: String, _ data: String, key: String? = nil, level: String = "connectivity", conclusion: String = "needs_you", buttons: [String] = [],
        since: UInt64 = 1, quiet: Bool = false, text: String? = nil
    ) -> AttentionItem {
        let given = buttons.map { "\"\($0)\"" }.joined(separator: ",")
        let json = #"{"key":"\#(key ?? "\(kind):x")","level":"\#(level)","conclusion_level":"\#(conclusion)","buttons":[\#(given)],"since_ms":\#(since),"updated_ms":\#(since),"quiet":\#(quiet),"text":"\#(text ?? "conclusion.\(kind)")","kind":"\#(kind)","data":\#(data)}"#
        return try! JSONDecoder().decode(AttentionItem.self, from: Data(json.utf8))
    }

    static func nodeDown(_ name: String = "hk", since: UInt64 = 1, failures: Int = 4, quiet: Bool = false) -> AttentionItem {
        item(
            "node_down", #"{"outbound":"\#(name)","stage":"tls","failures":\#(failures),"window_ms":12000}"#, key: "node_down:\(name)",
            buttons: ["open_group"], since: since, quiet: quiet)
    }

    /// What notifications, the home page's reminders and the log say is what the kernel names,
    /// in the sample every client reads.
    @Test func theSharedSentencesAreSaid() throws {
        struct Sample: Decodable {
            struct Said: Decodable { var event: Event, zh: String }
            struct Problem: Decodable { var problem: InsightProblem, zh: String }
            var events: [Said], problems: [Problem]
        }
        let file = ConclusionsFixtureTests.root.appendingPathComponent("apps/fixtures/sentences/sentences.json")
        let sample = try JSONDecoder().decode(Sample.self, from: Data(contentsOf: file))
        for row in sample.events {
            let line = LogEvent.of(LogEntry(event: row.event, level: .info, message: "", seq: 1, timeMs: 1))
            #expect(line.text.contains(row.zh))
            switch row.event.payload {
            case .attentionRaised(let item), .attentionUpdated(let item):
                #expect(AttentionWords.of(item).title() == row.zh)
                #expect(Attention.reasons([item], networkName: { $0 }).map(\.text) == [row.zh])
            case .insightFindingStarted(let f), .insightFindingEnded(let f):
                #expect(row.zh.hasPrefix(HomeLayers.subject(f)) && HomeLayers.subject(f) == f.cause?.siteName ?? "hk 或本地网络")
            default: break
            }
        }
        for row in sample.problems { #expect(ProblemWords(row.problem, network: { _ in nil }).title == row.zh) }
        // One that a newer kernel names is still said by its kind.
        #expect(ConclusionText.key("node_slow", text: "conclusion.node_slow/newer") == "node_slow")
        #expect(ConclusionText.key("node_slow", text: "conclusion.node_slow/unsure") == "node_slow/unsure")
    }

    @Test func everyKindHasATitleABodyAndASwitch() {
        #expect(Self.kinds.count == 21)
        #expect(Set(Self.kinds.map(\.kind)).count == Self.kinds.count)
        for k in Self.kinds {
            let item = Self.item(k.kind, k.data)
            #expect(Self.known(item.payload), "\(k.kind)")
            let words = AttentionWords.of(item)
            #expect(words.title(networkName: { $0 == "home" ? "家里" : nil }) == k.title, "\(k.kind)")
            #expect(words.body == k.body, "\(k.kind)")
            #expect(NotificationTopic.of(item) == k.topic, "\(k.kind)")
            // The system opens a login page itself.
            #expect(NotificationTopic.notifies(item) == (k.kind != "captive_portal"), "\(k.kind)")
            // The level is the kernel's: what tells why goes under its one switch, the rest never.
            #expect(NotificationTopic.of(Self.item(k.kind, k.data, conclusion: "tells_why")) == .tellsWhy, "\(k.kind)")
            for level in ["handled", "passing", "record_only"] {
                #expect(!NotificationTopic.notifies(Self.item(k.kind, k.data, conclusion: level)), "\(k.kind) \(level)")
            }
            // A title states the fact; no explanation after a comma.
            #expect(!k.title.contains(where: { "，。,.".contains($0) }), "\(k.kind)")
        }
        #expect(!NotificationTopic.tellsWhy.onByDefault)
        #expect(NotificationTopic.needsYou.allSatisfy { $0.onByDefault })
    }

    /// The buttons are the kernel's: none it does not give, each opening what its values name.
    @Test func buttonsAreTheKernels() {
        let down = #"{"outbound":"hk","group":"proxy","stage":"tls","failures":4,"window_ms":12000}"#
        #expect(Attention.Action.of(Self.item("node_down", down)).isEmpty)
        #expect(Attention.Action.of(Self.item("node_down", down, buttons: ["open_group"])) == [.open(.outbound("proxy"))])
        let portal = Self.item("captive_portal", #"{"portal":"http://login.wifi/"}"#, buttons: ["login", "temporary_direct"])
        #expect(Attention.Action.of(portal) == [.openPortal("http://login.wifi/"), .temporaryDirect])
        #expect(Attention.Action.of(Self.item("capture_external", #"{"which":"tun"}"#, buttons: ["restore_capture"])) == [.restoreCapture])
        #expect(Attention.Action.of(Self.item("rule_set_empty", #"{"rule_set":"ads","category":"http"}"#, buttons: ["open_rule_set"])) == [.open(.ruleSet("ads"))])
        #expect(
            Attention.Action.of(Self.item("tailscale_needs_login", #"{"endpoint":"ts","login_url":"https://x"}"#, buttons: ["login"]))
                == [.login("ts"), .removeEndpoint("ts")])
        #expect(Attention.Action.of(Self.item("managed_failed", #"{"host":"p","category":"http"}"#, buttons: ["retry_managed"])) == [.updateManaged])
        #expect(
            Attention.Action.of(Self.item("subscription_expired", #"{"subscription":"a","expire_ms":1}"#, buttons: ["open_subscription"]))
                == [.openSubscription("a")])
        // The provider the whole configuration follows is not among the node sources.
        let followed = Self.item("subscription_expired", #"{"subscription":"a","expire_ms":1,"managed":true}"#, buttons: ["open_subscription"])
        #expect(Attention.Action.of(followed) == [.openProvider] && Attention.Action.target(followed) == .openProvider)
        #expect(Attention.Action.of(Self.item("node_down", down, buttons: ["a_future_button"])).isEmpty)
        for a: Attention.Action in [.open(.outbound("proxy")), .openPortal("http://x/"), .temporaryDirect, .login("ts"), .openSubscription("a"), .openProvider, .undoAgent(7), .openAgentChange(7), .removeEndpoint("ts")] {
            #expect(Attention.Action(encoded: a.encoded) == a)
        }
        // A button's words come from the table.
        #expect(Attention.Action.categories.count == ConclusionButton.knownCases.count + 4)
        #expect(Attention.Action.categories.allSatisfy { c in c.titles.allSatisfy { !$0.isEmpty && $0 != c.id } })
        let slow = Self.item("local_network_slow", #"{"network":"home","stage":"connect","median_ms":380,"reference_median_ms":40}"#)
        #expect(AttentionWords.of(slow).body == "建连 380 ms，平时 40 ms")
        // No words wider than the numbers: the log line is the same headline and detail.
        let event = try! JSONDecoder().decode(
            Event.self, from: Data(#"{"kind":"attention_raised","data":\#(String(decoding: try! JSONEncoder().encode(Self.nodeDown()), as: UTF8.self))}"#.utf8))
        let log = LogEvent.of(LogEntry(event: event, level: .warn, message: "", seq: 1, timeMs: 1))
        #expect(log.text == "待处理 · hk 连不上 · 12 秒内 4 次握手失败")
    }

    @Test func levelsInterruptAsTheirNamesSay() {
        #expect(NotificationLevel.of(.connectivity) == .timeSensitive)
        #expect(NotificationLevel.of(.needsAction) == .active)
        #expect(NotificationLevel.of(.diagnosis) == .active)
        #expect(NotificationLevel.of(.headsUp) == .passive)
        #expect(Set(NotificationTopic.allCases.map(\.defaultsKey)).count == NotificationTopic.allCases.count)
    }

    func notifier(off: Set<NotificationTopic> = [], defaults: UserDefaults? = nil, now: UInt64 = 1_000_000) -> (Notifier, FakeCenter) {
        let center = FakeCenter()
        let n = Notifier(
            center: center, defaults: defaults ?? Self.freshDefaults(), allows: { !off.contains($0) },
            networkName: { $0 == "home" ? "家里" : nil }, clock: { now })
        return (n, center)
    }

    static func freshDefaults() -> UserDefaults {
        let name = "attention-tests-\(UUID().uuidString)"
        let d = UserDefaults(suiteName: name)!
        d.removePersistentDomain(forName: name)
        return d
    }

    @Test func showsARaisedItemOnceAtItsLevel() async {
        let (n, center) = notifier()
        await n.handle(.attentionRaised(Self.nodeDown()))
        await n.handle(.attentionRaised(Self.nodeDown()))
        #expect(center.log == ["add node_down:hk timeSensitive sound open_group"])
        #expect(center.shown["node_down:hk"]?.title == "hk 连不上")
        #expect(center.shown["node_down:hk"]?.userInfo[PostedNotification.actionKey] == "outbound:hk")
        // What only informs has no sound; said ahead, it goes into the list.
        let slow = Self.item(
            "node_slow", #"{"network":"home","outbound":"jp","states":["slower"],"stage":"tls"}"#, key: "node_slow:jp", level: "diagnosis",
            conclusion: "tells_why")
        await n.handle(.attentionRaised(slow))
        #expect(center.log.last == "add node_slow:jp active silent -")
        let low = Self.item(
            "subscription_quota_low", #"{"subscription":"a","used_bytes":95,"total_bytes":100}"#, key: "subscription_quota_low:a",
            level: "heads_up", conclusion: "tells_why", buttons: ["open_subscription"])
        await n.handle(.attentionRaised(low))
        #expect(center.log.last == "add subscription_quota_low:a passive silent open_subscription")
        // What only tells why waits for its switch, off by default.
        let why = Self.item("node_slow", #"{"network":"home","outbound":"jp","states":["slower"],"stage":"tls"}"#, key: "node_slow:jp", conclusion: "tells_why")
        let (off, quiet) = notifier(off: [.tellsWhy])
        await off.handle(.attentionRaised(why))
        #expect(quiet.log.isEmpty)
    }

    @Test func anEndpointThatWantsALoginCanBeDroppedFromItsNotification() async {
        let (n, center) = notifier()
        await n.handle(.attentionRaised(Self.item(
            "tailscale_needs_login", #"{"endpoint":"ts"}"#, key: "tailscale_needs_login:ts", level: "needs_action", buttons: ["login"])))
        let shown = center.shown["tailscale_needs_login:ts"]
        #expect(PostedNotification.actionKeys.map { shown?.userInfo[$0] } == ["login:ts", "remove_endpoint:ts"])
        #expect(Attention.Action.categories.first { $0.id == shown?.category }?.titles == ["登录", "不要了"])
    }

    @Test func whatTheAppInUseTellsIsNotToldAgain() async {
        let center = FakeCenter()
        var inUse = true
        let n = Notifier(center: center, defaults: Self.freshDefaults(), allows: { _ in true }, clock: { 1 }, toldInApp: { inUse })
        await n.handle(.attentionRaised(Self.nodeDown()))
        inUse = false
        // Not when it is read again after the app goes away either.
        await n.handle(.attentionListed([Self.nodeDown()]))
        #expect(center.log.isEmpty)
        await n.handle(.attentionRaised(Self.item("rule_set_empty", #"{"rule_set":"ads","category":"http"}"#, key: "rule_set_empty:ads")))
        #expect(center.log.count == 1)
    }

    @Test func aNewVersionIsToldOnceAndNotWhileTheAppShowsIt() async {
        let center = FakeCenter(), defaults = Self.freshDefaults()
        var inUse = true, on = true
        func notifier() -> Notifier { Notifier(center: center, defaults: defaults, allows: { _ in on }, toldInApp: { inUse }) }
        let n = notifier()
        await n.handle(.updateReady(version: "9.1.0"))
        inUse = false
        on = false
        await n.handle(.updateReady(version: "9.1.0"))
        #expect(center.log.isEmpty)
        on = true
        await n.handle(.updateReady(version: "9.1.0"))
        #expect(center.log == ["add update passive silent -"])
        #expect(center.shown["update"]?.title == "软件更新" && center.shown["update"]?.body == "Rivulet 9.1.0 现已可用")
        #expect(center.shown["update"]?.userInfo[PostedNotification.targetKey].flatMap(Attention.Action.init(encoded:)) == .openUpdate)
        // Not after a restart either, but the next one.
        await notifier().handle(.updateReady(version: "9.1.0"))
        #expect(center.log.count == 1)
        await n.handle(.updateReady(version: "9.2.0"))
        #expect(center.shown["update"]?.body == "Rivulet 9.2.0 现已可用")
        await n.handle(.updateGone)
        #expect(center.shown.isEmpty)
    }

    @Test func quietItemsTheUsersSwitchesAndLowerLevelsStayOut() async {
        let (n, center) = notifier(off: [.subscriptions])
        await n.handle(.attentionRaised(Self.nodeDown(quiet: true)))
        await n.handle(.attentionRaised(Self.item("subscription_used_up", #"{"subscription":"a","used_bytes":1,"total_bytes":1}"#)))
        await n.handle(.attentionRaised(Self.item("captive_portal", "{}", conclusion: "handled")))
        await n.handle(.attentionRaised(Self.item("local_network_slow", #"{"network":"home","stage":"tls","median_ms":3,"reference_median_ms":1}"#, conclusion: "passing")))
        await n.handle(.attentionRaised(Self.item("future_kind", "{}")))
        #expect(center.log.isEmpty)
        #expect(n.announced.isEmpty)
        // A quiet item is not shown later by its updates either.
        await n.handle(.attentionUpdated(Self.nodeDown(failures: 9, quiet: true)))
        #expect(center.log.isEmpty)
    }

    @Test func anUpdateReplacesQuietlyOnlyWhatIsShown() async {
        let (n, center) = notifier()
        await n.handle(.attentionRaised(Self.nodeDown()))
        await n.handle(.attentionUpdated(Self.nodeDown(failures: 7)))
        #expect(center.log.last == "add node_down:hk passive silent open_group")
        #expect(center.shown["node_down:hk"]?.body == "12 秒内 7 次握手失败")
        // Dismissed by the user: an update does not bring it back.
        center.shown["node_down:hk"] = nil
        await n.handle(.attentionUpdated(Self.nodeDown(failures: 8)))
        #expect(center.log.count == 2)
        // Never shown: an update does not show it.
        await n.handle(.attentionUpdated(Self.nodeDown("jp")))
        #expect(center.log.count == 2)
    }

    @Test func anEndedItemIsRemovedAndMayShowAgain() async {
        let (n, center) = notifier()
        await n.handle(.attentionRaised(Self.nodeDown()))
        await n.handle(.attentionResolved(AttentionResolution(payload: .unknown(kind: "node_down", data: .null), ended: .recovered, endedMs: 2, key: "node_down:hk", sinceMs: 1, text: "conclusion.node_down")))
        #expect(center.log.last == "remove node_down:hk")
        #expect(center.shown.isEmpty && n.announced.isEmpty)
        // Held again later (not within the cooldown, or it would be quiet): shown again.
        await n.handle(.attentionRaised(Self.nodeDown(since: 2)))
        #expect(center.log.last == "add node_down:hk timeSensitive sound open_group")
    }

    /// On connecting, the kernel's list decides: notifications of items it no longer holds,
    /// or holds since another time, go; the rest are brought up to date; nothing new shows.
    @Test func theListOnConnectingIsTheTruth() async {
        let defaults = Self.freshDefaults()
        let (n, center) = notifier(defaults: defaults)
        await n.handle(.attentionRaised(Self.nodeDown("hk")))
        await n.handle(.attentionRaised(Self.nodeDown("jp")))
        await n.handle(.attentionRaised(Self.nodeDown("sg")))
        center.log = []
        await n.handle(.attentionListed([Self.nodeDown("hk", failures: 5), Self.nodeDown("sg", since: 9), Self.nodeDown("us")]))
        #expect(center.log == ["remove node_down:jp,node_down:sg", "add node_down:hk passive silent open_group"])
        #expect(center.shown["node_down:hk"]?.body == "12 秒内 5 次握手失败")
        #expect(Set(center.shown.keys) == ["node_down:hk"])
        #expect(n.announced == ["node_down:hk": 1])

        // Another launch remembers what was shown: the same item is not shown twice.
        let (again, center2) = notifier(defaults: defaults)
        await again.handle(.attentionRaised(Self.nodeDown("hk")))
        #expect(center2.log.isEmpty)
        await again.handle(.attentionRaised(Self.nodeDown("sg", since: 9)))
        #expect(center2.log == ["add node_down:sg timeSensitive sound open_group"])
    }

    @Test func theListShowsWhatBeganWithinTheLastMinute() async {
        let (n, center) = notifier(now: 70_000)
        // Began during a short gap: shown, at its level. Older: under the mark only.
        await n.handle(.attentionListed([Self.nodeDown("hk", since: 10_000), Self.nodeDown("jp", since: 9_999), Self.nodeDown("sg", since: 20_000, quiet: true)]))
        #expect(center.log == ["add node_down:hk timeSensitive sound open_group"])
        #expect(n.announced == ["node_down:hk": 10_000])
        // The next list does not show it again.
        await n.handle(.attentionListed([Self.nodeDown("hk", since: 10_000)]))
        #expect(center.log == ["add node_down:hk timeSensitive sound open_group", "add node_down:hk passive silent open_group"])
    }

    /// The system opens a network's login page itself.
    @Test func aNetworkThatWantsALoginIsNotNotified() async {
        let (n, center) = notifier()
        await n.handle(.attentionRaised(Self.item("captive_portal", #"{"portal":"http://login.wifi/"}"#)))
        #expect(center.log.isEmpty)
    }

    /// A reminder that came while the kernel did not run is the item's notification once the
    /// kernel lists it, and goes when the kernel does not.
    @Test func aReminderBecomesTheItemsOrGoes() async throws {
        let (n, center) = notifier(now: 900_000)
        for r in SubscriptionReminders.plan([.init(name: "a", expireMs: 5_000, aheadMs: nil), .init(name: "b", expireMs: 5_000, aheadMs: nil)], now: 0) {
            center.shown[r.notification.id] = r.notification
        }
        let item = Self.item("subscription_expired", #"{"subscription":"a","expire_ms":5000}"#, key: "subscription_expired:a", since: 600_000)
        await n.handle(.attentionListed([item]))
        #expect(Set(center.shown.keys) == ["subscription_expired:a"])
        #expect(center.shown["subscription_expired:a"]?.sound == false)
        #expect(center.shown["subscription_expired:a"]?.userInfo[PostedNotification.targetKey] == "subscription:a")
        #expect(n.announced == ["subscription_expired:a": 600_000])
    }

    static func expiry(_ kind: String, _ name: String = "a", at expire: UInt64, since: UInt64, quiet: Bool = false) -> AttentionItem {
        item("subscription_\(kind)", #"{"subscription":"\#(name)","expire_ms":\#(expire)}"#, key: "subscription_\(kind):\(name)",
             level: "needs_action", since: since, quiet: quiet)
    }

    /// That an expiry is near and that it has passed are each told once, by the kernel or by the
    /// system.
    @Test func anExpiryIsToldWhenNearAndWhenPassed() async {
        let center = FakeCenter()
        let day: UInt64 = 86_400_000
        var now = 10 * day
        let defaults = Self.freshDefaults()
        let n = Notifier(center: center, defaults: defaults, allows: { _ in true }, clock: { now })
        // The kernel goes: the system will tell. Of one near already the kernel has told.
        await n.handle(.subscriptionExpiries([.init(name: "a", expireMs: 20 * day, aheadMs: 3 * day), .init(name: "near", expireMs: 12 * day, aheadMs: 3 * day)]))
        func at(_ day: Int) -> Date { Date(timeIntervalSince1970: Double(day) * 86_400) }
        #expect(center.scheduled.mapValues(\.at) == [
            "subscription_expiring:a": at(17), "subscription_expired:a": at(20), "subscription_expired:near": at(12),
        ])
        #expect(center.scheduled.values.allSatisfy { $0.notification.sound })
        // The first came and was cleared. The kernel comes back and finds it near: nothing more.
        now = 18 * day
        await n.handle(.subscriptionExpiries([]))
        #expect(center.scheduled.isEmpty)
        await n.handle(.attentionListed([]))
        center.log = []
        await n.handle(.attentionRaised(Self.expiry("expiring", at: 20 * day, since: now)))
        #expect(center.log.isEmpty)
        // Neither from another launch.
        let again = Notifier(center: center, defaults: defaults, allows: { _ in true }, clock: { now })
        await again.handle(.attentionRaised(Self.expiry("expiring", at: 20 * day, since: now + 1)))
        #expect(center.log.isEmpty)
        // It passes, and the reminder of that was taken back before: news.
        now = 20 * day
        await again.handle(.attentionRaised(Self.expiry("expired", at: 20 * day, since: now)))
        #expect(center.log == ["add subscription_expired:a active sound -"])
        // Renewed: told anew.
        await again.handle(.attentionRaised(Self.expiry("expiring", at: 23 * day, since: now + 1)))
        #expect(center.log.last == "add subscription_expiring:a active sound -")
    }

    /// Taken back before it came, a reminder told nothing.
    @Test func aReminderTakenBackDoesNotCount() async {
        var now: UInt64 = 1_000
        let center = FakeCenter()
        let n = Notifier(center: center, defaults: Self.freshDefaults(), allows: { _ in true }, clock: { now })
        let expiries: [SubscriptionReminders.Expiry] = [.init(name: "a", expireMs: 9_000, aheadMs: 3_000)]
        await n.handle(.subscriptionExpiries(expiries))
        #expect(center.scheduled.count == 2)
        // The same again leaves it as it is.
        center.scheduled = [:]
        await n.handle(.subscriptionExpiries(expiries))
        #expect(center.scheduled.isEmpty)
        await n.handle(.subscriptionExpiries([]))
        now = 7_000
        await n.handle(.attentionRaised(Self.expiry("expiring", at: 9_000, since: now)))
        #expect(center.log == ["add subscription_expiring:a active sound -"])
        // Not with the switch off.
        let (off, none) = notifier(off: [.subscriptions], now: 1_000)
        await off.handle(.subscriptionExpiries(expiries))
        #expect(none.scheduled.isEmpty)
    }

    @Test func savedFilesInARowAreOneNotification() async {
        let (n, center) = notifier()
        for name in ["a.jpg", "b.jpg", "c.jpg"] {
            await n.handle(.taildropReceived(name: name, from: "mac.tailnet.example", url: URL(fileURLWithPath: "/tmp/收件/\(name)")))
        }
        #expect(center.log == ["add taildrop:saved active silent -", "add taildrop:saved passive silent -", "add taildrop:saved passive silent -"])
        #expect(center.shown["taildrop:saved"]?.title == "收到来自 mac 的 3 个文件")
        #expect(center.shown["taildrop:saved"]?.body == "c.jpg 等 → 收件")
        #expect(center.shown["taildrop:saved"]?.userInfo[PostedNotification.revealKey] == "/tmp/收件/c.jpg")
    }

    @Test func filesInARowAreOneNotification() async {
        let center = FakeCenter()
        var now: UInt64 = 1
        let n = Notifier(center: center, defaults: Self.freshDefaults(), allows: { _ in true }, clock: { now })
        func arrive(_ name: String, from: String = "mac.tailnet.example") async {
            await n.handle(.fileWaiting(endpoint: "ts", name: name, from: from, size: 1_200_000))
        }
        await arrive("a.jpg")
        let id = "taildrop-ts"
        #expect(center.log == ["add taildrop-ts active silent -"])
        #expect(center.shown[id]?.title == "收到来自 mac 的文件")
        #expect(center.shown[id]?.body == "a.jpg · 1.20 MB")
        // More of the row: counted, without a banner.
        now = 30_000
        await arrive("b.jpg")
        #expect(center.log.last == "add taildrop-ts passive silent -")
        #expect(center.shown[id]?.title == "收到来自 mac 的 2 个文件")
        #expect(center.shown[id]?.body == "b.jpg 等 · 2.40 MB")
        // Later, still shown: news again, counting on.
        now = 200_000
        await arrive("c.jpg", from: "phone")
        #expect(center.log.last == "add taildrop-ts active silent -")
        #expect(center.shown[id]?.title == "收到 3 个文件")
        // Dismissed: the next one starts over.
        center.shown[id] = nil
        now = 400_000
        await arrive("d.jpg")
        #expect(center.shown[id]?.title == "收到来自 mac 的文件")
        // Taken by the app: gone, and the next one starts over at once.
        await n.handle(.filesTaken(endpoint: "ts"))
        #expect(center.shown.isEmpty)
        now = 400_001
        await arrive("e.jpg")
        #expect(center.log.last == "add taildrop-ts active silent -")
        #expect(center.shown[id]?.title == "收到来自 mac 的文件")
        // The switch is off.
        let (off, none) = notifier(off: [.taildrop])
        await off.handle(.fileWaiting(endpoint: "ts", name: "a", from: "mac", size: 1))
        #expect(none.log.isEmpty)
    }

    @Test func savedFilesSaySo() {
        var tally = FileTally()
        tally.add("a.jpg", from: "mac", size: 10, at: 1)
        #expect(tally.title(saved: true) == "来自 mac 的文件已存好")
        tally.add("b.jpg", from: nil, size: 10, at: 2)
        #expect(tally.title(saved: true) == "2 个文件已存好")
        #expect(tally.title(saved: false) == "收到 2 个文件")
    }

    @Test func theAppsOwnNotifications() async {
        let (n, center) = notifier(off: [.taildrop])
        await n.handle(.disconnected(reason: "gone"))
        await n.handle(.taildropReceived(name: "a.jpg", from: nil, url: URL(fileURLWithPath: "/tmp/a.jpg")))
        await n.handle(.reconnected)
        #expect(center.log == ["add disconnected active sound -", "remove disconnected"])
        let (quiet, c2) = notifier(off: [.disconnect])
        await quiet.handle(.disconnected(reason: "gone"))
        #expect(c2.log.isEmpty)
    }
}

/// Records what the notifier asks of the notification center.
@MainActor
final class FakeCenter: NotificationCenterClient {
    var shown: [String: PostedNotification] = [:]
    var log: [String] = []

    func add(_ n: PostedNotification) {
        shown[n.id] = n
        log.append("add \(n.id) \(n.level.rawValue) \(n.sound ? "sound" : "silent") \(n.category ?? "-")")
    }

    var scheduled: [String: (notification: PostedNotification, at: Date)] = [:]

    func schedule(_ n: PostedNotification, at date: Date) async { scheduled[n.id] = (n, date) }

    func unschedule(_ prefixes: [String]) async {
        scheduled = scheduled.filter { id, _ in !prefixes.contains { id.hasPrefix($0) } }
    }

    func remove(_ ids: [String]) {
        for id in ids { shown[id] = nil }
        log.append("remove \(ids.joined(separator: ","))")
    }

    func deliveredAttention() async -> [String: UInt64] {
        shown.compactMapValues { n in n.userInfo[PostedNotification.sinceKey].flatMap(UInt64.init) }
    }

    func shows(_ id: String) async -> Bool { shown[id] != nil }
}
