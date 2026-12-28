#if targetEnvironment(simulator)
import XCTest

/// Sample-only navigation. These paths must never start the device's VPN.
final class HomeNavigationTests: XCTestCase {
    @MainActor
    func testConnectionsAndBackKeepTheSelectedRange() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-range", "minute", "-insightMode", "discoveries"]
        app.launch()
        defer { app.terminate() }

        let hour = app.buttons["1 小时"]
        XCTAssertTrue(hour.waitForExistence(timeout: 10))
        hour.tap()
        XCTAssertTrue(hour.isSelected)
        let connections = app.buttons.matching(NSPredicate(format: "label CONTAINS '活动连接'")).firstMatch
        XCTAssertTrue(connections.waitForExistence(timeout: 5))
        connections.tap()
        let selected = app.navigationBars["连接"].buttons["连接"]
        XCTAssertTrue(selected.waitForExistence(timeout: 5))
        XCTAssertTrue(selected.isSelected)
        app.tabBars.buttons["首页"].tap()
        XCTAssertTrue(hour.waitForExistence(timeout: 5))
        XCTAssertTrue(hour.isSelected)
    }

    @MainActor
    func testServiceRowOpensItsOwnDetail() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule", "-homeScroll", "bottom"]
        app.launch()
        defer { app.terminate() }

        // The section's default is the busiest. Each row must keep its own destination.
        for name in ["apple.com", "github.com"] {
            let service = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", name)).firstMatch
            XCTAssertTrue(service.wait(for: \.isHittable, toEqual: true, timeout: 10))
            service.tap()
            // The reading's details first, then the object they lead to.
            let insight = app.buttons["在洞察中查看"]
            XCTAssertTrue(insight.wait(for: \.isHittable, toEqual: true, timeout: 5))
            insight.tap()
            XCTAssertTrue(app.navigationBars["网站"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.staticTexts[name].waitForExistence(timeout: 5))
            app.tabBars.buttons["首页"].tap()
        }
    }

    /// Also when the insight tab was left at its first page, which is under the site's then.
    @MainActor
    func testAServiceOpensOverTheInsightTabAsItWasLeft() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule", "-homeScroll", "bottom", "-insightMode", "links"]
        app.launch()
        defer { app.terminate() }
        app.tabBars.buttons["洞察"].tap()
        XCTAssertTrue(app.buttons.matching(identifier: "connection-row").firstMatch.waitForExistence(timeout: 8))
        app.tabBars.buttons["首页"].tap()
        let service = app.buttons.matching(NSPredicate(format: "label CONTAINS 'github.com'")).firstMatch
        XCTAssertTrue(service.wait(for: \.isHittable, toEqual: true, timeout: 10))
        service.tap()
        let insight = app.buttons["在洞察中查看"]
        XCTAssertTrue(insight.wait(for: \.isHittable, toEqual: true, timeout: 5))
        insight.tap()
        XCTAssertTrue(app.navigationBars["网站"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["github.com"].waitForExistence(timeout: 5))
    }

    /// The bar's capsule spreads what holds; one tap more acts on it or opens its page.
    @MainActor
    func testNoticesSpreadFromTheBar() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule"]
        app.launch()
        defer { app.terminate() }

        let pill = app.buttons.matching(NSPredicate(format: "label ENDSWITH '条提醒'")).firstMatch
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        let down = app.buttons.matching(NSPredicate(format: "label CONTAINS 'us-naive 连不上'")).firstMatch
        XCTAssertFalse(down.exists)
        pill.tap()
        XCTAssertTrue(down.wait(for: \.isHittable, toEqual: true, timeout: 3))
        XCTAssertTrue(app.buttons["换节点"].firstMatch.isHittable)
        app.buttons["近 1 小时"].tap()
        XCTAssertTrue(app.staticTexts["近 1 小时"].waitForExistence(timeout: 5))
        XCTAssertFalse(down.exists)
        app.terminate()

        app.launch()
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        pill.tap()
        XCTAssertTrue(down.wait(for: \.isHittable, toEqual: true, timeout: 3))
        down.tap()
        XCTAssertTrue(app.tabBars.buttons["洞察"].wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertTrue(app.staticTexts["us-naive"].waitForExistence(timeout: 5))
    }

    /// An endpoint that waits for its login can be dropped from its notice, once confirmed.
    @MainActor
    func testANoticeDropsAnEndpointNobodyWants() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-notices", "none", "-tailscale", "login"]
        app.launch()
        defer { app.terminate() }

        let pill = app.buttons.matching(NSPredicate(format: "label ENDSWITH '条提醒'")).firstMatch
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        pill.tap()
        let unwanted = app.buttons["不要了"]
        XCTAssertTrue(unwanted.wait(for: \.isHittable, toEqual: true, timeout: 5))
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = "notice-unwanted"
        picture.lifetime = .keepAlways
        add(picture)
        unwanted.tap()
        XCTAssertTrue(app.alerts["删除 Tailscale「ts」？"].waitForExistence(timeout: 5))
        let question = XCTAttachment(screenshot: app.screenshot())
        question.name = "notice-unwanted-asks"
        question.lifetime = .keepAlways
        add(question)
        app.alerts.buttons.firstMatch.tap()
        XCTAssertTrue(app.alerts.firstMatch.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.tabBars.buttons["首页"].isSelected)
    }

    /// On every page they spread below the title bar, which stays as it was, with their own way out.
    @MainActor
    func testAListOfNoticesLongerThanTheScreenScrolls() {
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-homeOpen", "notices", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        let first = app.staticTexts["us-naive 连不上"].firstMatch, hour = app.buttons["近 1 小时"].firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 10) && hour.waitForExistence(timeout: 5))
        sleep(1)
        let from = first.frame.minY, screen = app.windows.firstMatch.frame.maxY
        XCTAssertGreaterThan(hour.frame.maxY, screen, "the list has to be longer than the screen")
        let page = app.windows.firstMatch
        page.coordinate(withNormalizedOffset: .init(dx: 0.4, dy: 0.8)).press(forDuration: 0.05, thenDragTo: page.coordinate(withNormalizedOffset: .init(dx: 0.4, dy: 0.3)))
        sleep(1)
        XCTAssertLessThan(first.exists ? first.frame.minY : -.infinity, from - 50)
    }

    @MainActor
    func testNoticesSpreadBelowTheTitleBarOfAnyPage() {
        continueAfterFailure = false
        for page in [["-tab", "rules"], ["-tab", "logs"], ["-tab", "insight"], ["-tab", "devices", "-links", "paired", "-device", "YES"]] {
            let app = XCUIApplication()
            app.launchArguments = ["-sample", "YES", "-homeOpen", "notices"] + page
            app.launch()
            defer { app.terminate() }
            let hour = app.buttons["近 1 小时"], bar = app.navigationBars.firstMatch
            XCTAssertTrue(hour.waitForExistence(timeout: 8))
            // The page behind may still be coming in.
            sleep(1)
            let cross = app.buttons.matching(NSPredicate(format: "label == '收起提醒'")).allElementsBoundByIndex.map(\.frame).first { $0.width < 60 } ?? .zero
            let own = (bar.buttons.allElementsBoundByIndex + bar.staticTexts.allElementsBoundByIndex).map(\.frame)
            XCTAssertTrue(cross.width > 0 && bar.frame.contains(cross) && cross.midX > bar.frame.midX, "\(page) \(cross)")
            XCTAssertFalse(own.contains { $0.intersects(cross.insetBy(dx: 6, dy: 6)) }, "\(page) \(cross) \(own)")
            app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: cross.midX, dy: cross.midY)).tap()
            XCTAssertTrue(hour.waitForNonExistence(timeout: 3), "\(page)")
            XCTAssertEqual((bar.buttons.allElementsBoundByIndex + bar.staticTexts.allElementsBoundByIndex).map(\.frame), own, "\(page)")
        }

        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-homeOpen", "notices", "-tab", "rules"]
        app.launch()
        defer { app.terminate() }
        let hour = app.buttons["近 1 小时"]
        XCTAssertTrue(hour.waitForExistence(timeout: 8))
        hour.tap()
        XCTAssertTrue(app.staticTexts["近 1 小时"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.tabBars.buttons["规则"].isSelected)
    }

    /// On any page, a notice that comes floats and then goes to the bar by itself.
    @MainActor
    func testANoticeFloatsOnAnyPageAndIsKeptInTheBar() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-notices", "arrive", "-tab", "rules"]
        app.launch()
        defer { app.terminate() }

        let slow = app.buttons.matching(NSPredicate(format: "label CONTAINS 'tokyo-naive 变慢'")).firstMatch
        XCTAssertTrue(slow.waitForExistence(timeout: 15))
        XCTAssertTrue(slow.waitForNonExistence(timeout: 8))
        app.tabBars.buttons["首页"].tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label ENDSWITH '条提醒'")).firstMatch.waitForExistence(timeout: 5))
    }

    @MainActor
    func testWithoutNoticesTheClockOpensTheLastHour() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-notices", "none"]
        app.launch()
        defer { app.terminate() }

        let activity = app.buttons["设备活动"]
        XCTAssertTrue(activity.waitForExistence(timeout: 10))
        activity.tap()
        XCTAssertTrue(app.staticTexts["近 1 小时"].waitForExistence(timeout: 5))
    }

    /// A change of the configuration in the last hour opens the version it made.
    @MainActor
    func testAChangeInTheLastHourOpensItsVersion() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule", "-notices", "none"]
        app.launch()
        defer { app.terminate() }

        func keep(_ name: String) {
            let picture = XCTAttachment(screenshot: app.screenshot())
            picture.name = name
            picture.lifetime = .keepAlways
            add(picture)
        }
        let activity = app.buttons["设备活动"]
        XCTAssertTrue(activity.waitForExistence(timeout: 10))
        activity.tap()
        let change = app.buttons.matching(NSPredicate(format: "label CONTAINS '配置'")).firstMatch
        XCTAssertTrue(change.wait(for: \.isHittable, toEqual: true, timeout: 5))
        keep("last-hour")
        change.tap()
        XCTAssertTrue(app.staticTexts["版本记录"].wait(for: \.isHittable, toEqual: true, timeout: 8))
        let version = app.cells.containing(NSPredicate(format: "label CONTAINS '21 分钟前'")).firstMatch
        XCTAssertTrue(version.wait(for: \.isHittable, toEqual: true, timeout: 5))
        // Once pushed, at the end of the page and not half behind the tab bar.
        let oldest = app.cells.containing(NSPredicate(format: "label CONTAINS '2 天前'")).firstMatch
        XCTAssertTrue(oldest.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertLessThanOrEqual(oldest.frame.maxY, app.tabBars.firstMatch.frame.minY)
        keep("last-hour-version")
    }

    @MainActor
    func testModeMenuKeepsOptionsAndShowsCurrentSelection() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule"]
        app.launch()
        defer { app.terminate() }

        let mode = app.buttons["模式"]
        XCTAssertTrue(mode.waitForExistence(timeout: 8))
        XCTAssertEqual(mode.value as? String, "规则")
        mode.tap()
        XCTAssertTrue(app.buttons["直连"].waitForExistence(timeout: 3))
        XCTAssertTrue(app.buttons["规则"].exists)
        app.buttons["全局"].tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label == '模式' AND value == '全局'")).firstMatch.waitForExistence(timeout: 4))
    }

    /// Back from the configuration is the home page it was opened from; opened from the list
    /// of the "更多" tab it is that list.
    @MainActor
    func testReviewStartupProfileWhileStopped() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES"]
        app.launch()
        defer { app.terminate() }

        let profile = app.buttons.matching(NSPredicate(format: "label CONTAINS '启动配置' AND label CONTAINS '日常'")).firstMatch
        XCTAssertTrue(profile.waitForExistence(timeout: 8))
        profile.tap()
        XCTAssertTrue(app.navigationBars["配置"].waitForExistence(timeout: 5))
        app.navigationBars["配置"].buttons.firstMatch.tap()
        XCTAssertTrue(app.navigationBars.buttons["启动"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.tabBars.buttons["首页"].isSelected)

        app.tabBars.buttons["更多"].tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH '配置'")).firstMatch.tap()
        XCTAssertTrue(app.navigationBars["配置"].waitForExistence(timeout: 5))
        app.navigationBars["配置"].buttons.firstMatch.tap()
        XCTAssertTrue(app.navigationBars["更多"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testClearEmptyRuleFilter() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-tab", "rules", "-ruleQuery", "no_such_filter"]
        app.launch()
        defer { app.terminate() }

        let clear = app.buttons["清除筛选"]
        XCTAssertTrue(clear.waitForExistence(timeout: 8))
        clear.tap()
        let first = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'global mode'")).firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertFalse(clear.exists)
    }

    /// An endpoint opened from the list of the "更多" tab goes back to it, not to the tab before.
    @MainActor
    func testAnEndpointGoesBackToTheList() {
        let app = launch("-tab", "rules")
        defer { app.terminate() }
        openEndpointFromMore(app)
        app.navigationBars.buttons.firstMatch.tap()
        expectMore(app)
        // Again, swiped back this time.
        openEndpointFromMore(app)
        swipeBack(app)
        expectMore(app)
        // Left open for another tab, it is still there, and still one of the list.
        openEndpointFromMore(app)
        app.tabBars.buttons["规则"].tap()
        XCTAssertTrue(app.navigationBars["规则"].waitForExistence(timeout: 5))
        app.tabBars.buttons["更多"].tap()
        XCTAssertTrue(app.navigationBars["ts"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.firstMatch.tap()
        expectMore(app)
    }

    /// Opened from a tab it goes back there, also when the "更多" tab's list was just looked at.
    @MainActor
    func testAnEndpointGoesBackToTheTabItWasOpenedFrom() {
        let app = launch("-notices", "none", "-tailscale", "login")
        defer { app.terminate() }
        let more = app.tabBars.buttons["更多"]
        XCTAssertTrue(more.wait(for: \.isHittable, toEqual: true, timeout: 8))
        let home = app.tabBars.buttons["首页"]
        for swiped in [false, true] {
            more.tap()
            expectMore(app)
            home.tap()
            let pill = app.buttons.matching(NSPredicate(format: "label ENDSWITH '条提醒'")).firstMatch
            XCTAssertTrue(pill.wait(for: \.isHittable, toEqual: true, timeout: 10))
            pill.tap()
            let notice = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Tailscale ts 需要登录'")).firstMatch
            XCTAssertTrue(notice.wait(for: \.isHittable, toEqual: true, timeout: 5))
            notice.tap()
            XCTAssertTrue(app.navigationBars["ts"].waitForExistence(timeout: 5))
            if swiped { swipeBack(app) } else { app.navigationBars.buttons.firstMatch.tap() }
            XCTAssertTrue(home.wait(for: \.isSelected, toEqual: true, timeout: 5))
        }
    }

    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES"] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func openEndpointFromMore(_ app: XCUIApplication) {
        let more = app.tabBars.buttons["更多"]
        XCTAssertTrue(more.wait(for: \.isHittable, toEqual: true, timeout: 8))
        if !more.isSelected { more.tap() }
        expectMore(app)
        let endpoint = app.buttons.matching(NSPredicate(format: "label CONTAINS '台在线'")).firstMatch
        XCTAssertTrue(endpoint.wait(for: \.isHittable, toEqual: true, timeout: 5))
        endpoint.tap()
        XCTAssertTrue(app.navigationBars["更多"].waitForNonExistence(timeout: 5))
    }

    @MainActor
    private func swipeBack(_ app: XCUIApplication) {
        app.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)))
    }

    @MainActor
    private func expectMore(_ app: XCUIApplication) {
        XCTAssertTrue(app.navigationBars["更多"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.tabBars.buttons["更多"].isSelected)
    }

    /// 换节点 leads to the nodes of the group that uses the one in trouble.
    @MainActor
    func testANoticeOpensTheGroupToChange() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-home", "rule"]
        app.launch()
        defer { app.terminate() }

        let pill = app.buttons.matching(NSPredicate(format: "label ENDSWITH '条提醒'")).firstMatch
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        pill.tap()
        let change = app.buttons["换节点"].firstMatch
        XCTAssertTrue(change.wait(for: \.isHittable, toEqual: true, timeout: 5))
        change.tap()
        XCTAssertTrue(app.navigationBars["proxy"].waitForExistence(timeout: 5))
    }

    @MainActor
    private func stopped(vpn: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-vpn", vpn]
        app.launch()
        return app
    }

    /// The switch is one button at the end of the toolbar, of one place and size whatever it does;
    /// the middle of the page has none, only the way to the configuration it starts on.
    @MainActor
    func testTheSwitchStaysInItsPlace() {
        let app = stopped(vpn: "connects")
        defer { app.terminate() }
        let (start, stop) = (app.navigationBars.buttons["启动"], app.navigationBars.buttons["停止"])
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 8))
        XCTAssertEqual(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '启动'")).count, 2, "启动 and 启动配置")
        let (place, title) = (start.frame, app.navigationBars.staticTexts["首页"].frame)
        XCTAssertGreaterThan(place.maxX, app.frame.width - 40)
        keep(app, "home-stopped")
        start.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS '活动连接'")).firstMatch.waitForExistence(timeout: 8))
        XCTAssertTrue(stop.isHittable && !start.exists)
        XCTAssertEqual(stop.frame.minX, place.minX, accuracy: 1)
        XCTAssertEqual(stop.frame.width, place.width, accuracy: 1)
        XCTAssertEqual(stop.frame.midY, place.midY, accuracy: 1)
        XCTAssertEqual(app.navigationBars.staticTexts["首页"].frame, title)
        XCTAssertTrue(app.navigationBars.staticTexts["VPN 已连接"].exists)
        keep(app, "home-running")
        stop.tap()
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertFalse(stop.exists)
    }

    /// A start is given up with the same button.
    @MainActor
    func testAStartIsGivenUp() {
        let app = stopped(vpn: "waits")
        defer { app.terminate() }
        let (start, stop) = (app.navigationBars.buttons["启动"], app.navigationBars.buttons["停止"])
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 8))
        let (place, title) = (start.frame, app.navigationBars.staticTexts["首页"].frame)
        start.tap()
        XCTAssertTrue(stop.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(app.staticTexts["正在启动"].exists)
        XCTAssertEqual(stop.frame.minX, place.minX, accuracy: 1)
        XCTAssertEqual(stop.frame.width, place.width, accuracy: 1)
        XCTAssertEqual(app.navigationBars.staticTexts["首页"].frame, title)
        keep(app, "home-starting")
        stop.tap()
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(app.staticTexts["VPN 未连接"].exists)
    }

    @MainActor
    func testAFailedStartIsSaidOnTheHomePage() {
        let app = stopped(vpn: "fails")
        defer { app.terminate() }
        let start = app.navigationBars.buttons["启动"]
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 8))
        start.tap()
        XCTAssertTrue(app.staticTexts["VPN 没有响应，请重试。多次失败时请重启手机。"].waitForExistence(timeout: 8))
        XCTAssertTrue(start.isHittable)
        keep(app, "home-failed")
    }

    /// Without a configuration there is nothing to start: the page leads to one.
    @MainActor
    func testWithoutAConfigurationTheHomePageLeadsToOne() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-links", "none", "-firstRun", "YES"]
        app.launch()
        defer { app.terminate() }
        let later = app.buttons["稍后再说"]
        XCTAssertTrue(later.wait(for: \.isHittable, toEqual: true, timeout: 8))
        later.tap()
        let step = app.buttons.matching(NSPredicate(format: "label IN {'导入配置', '继续设置'}")).firstMatch
        XCTAssertTrue(step.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertFalse(app.navigationBars.buttons["启动"].exists)
        keep(app, "home-none")
        step.tap()
        XCTAssertTrue(app.staticTexts["从哪里开始？"].waitForExistence(timeout: 5))
    }

    /// Started from a page that is empty without it, the VPN says there why it did not start,
    /// and so does the next such page.
    @MainActor
    func testAFailedStartIsSaidWhereItWasAskedFor() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-vpn", "fails", "-tab", "insight"]
        app.launch()
        defer { app.terminate() }
        let why = app.staticTexts["VPN 没有响应，请重试。多次失败时请重启手机。"]
        let start = app.buttons["启动"].firstMatch
        XCTAssertTrue(start.wait(for: \.isHittable, toEqual: true, timeout: 8))
        XCTAssertFalse(why.exists)
        start.tap()
        XCTAssertTrue(why.waitForExistence(timeout: 8))
        keep(app, "insight-failed")
        app.tabBars.buttons["更多"].tap()
        app.buttons["诊断"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["诊断"].waitForExistence(timeout: 5))
        XCTAssertTrue(why.waitForExistence(timeout: 5))
        keep(app, "diagnose-failed")
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }
}
#endif
