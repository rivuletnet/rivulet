#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample kernel. No VPN profile, entitlement or external service.
final class InsightTests: XCTestCase {
    @MainActor
    private func launch(_ mode: String, _ arguments: String..., report: String = "slow") -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-report", report, "-tab", "insight", "-insightMode", mode] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func row(_ app: XCUIApplication, _ kind: String, containing text: String? = nil) -> XCUIElement {
        let rows = app.buttons.matching(identifier: kind)
        guard let text else { return rows.firstMatch }
        return rows.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    @MainActor
    private func tap(_ element: XCUIElement, _ message: String = "") {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), message)
        element.tap()
    }

    /// Scrolls until it stands clear of the tab bar.
    @MainActor
    private func reveal(_ element: XCUIElement, in app: XCUIApplication) {
        XCTAssertTrue(element.waitForExistence(timeout: 8))
        for _ in 0..<5 where !element.isHittable || element.frame.maxY > app.tabBars.firstMatch.frame.minY { app.swipeUp(velocity: .slow) }
    }

    @MainActor
    private func back(_ app: XCUIApplication, from title: String) {
        let bar = app.navigationBars[title]
        XCTAssertTrue(bar.waitForExistence(timeout: 5), title)
        bar.buttons.firstMatch.tap()
    }

    // MARK: 连接

    /// A connection's destination goes elsewhere for a while, and the rules have it.
    @MainActor
    func testAConnectionIsSentElsewhere() {
        let app = launch("links", "-openFlow", "1", "-reroute", "YES")
        defer { app.terminate() }
        let sheet = app.navigationBars["更改走向"]
        XCTAssertTrue(sheet.waitForExistence(timeout: 15))
        tap(sheet.buttons["更改"])
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS '改走'")).firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["撤销"].exists)
        app.tabBars.buttons["规则"].tap()
        XCTAssertTrue(app.buttons["规则 11"].waitForExistence(timeout: 5))
    }

    /// The rows above the list make room when it is read down, and come back on a pull up.
    @MainActor
    func testTheControlsLeaveOnTheWayDownAndComeBackOnAPull() {
        let app = launch("links", report: "many")
        defer { app.terminate() }
        let status = app.segmentedControls.firstMatch
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 8))
        XCTAssertTrue(status.isHittable)
        app.swipeUp()
        XCTAssertTrue(status.waitForNonExistence(timeout: 3))
        app.swipeUp()
        app.swipeDown(velocity: .slow)
        // Not only at the top, where there are always controls; and they work where they came back.
        XCTAssertTrue(status.waitForExistence(timeout: 3))
        XCTAssertLessThan(row(app, "connection-row").frame.minY, 0)
        let active = status.buttons.matching(NSPredicate(format: "label BEGINSWITH '活动'")).firstMatch
        active.tap()
        XCTAssertTrue(active.wait(for: \.isSelected, toEqual: true, timeout: 3))
    }

    /// Another list starts from its top, with its controls, wherever the last one was read.
    @MainActor
    func testANarrowedListStartsAtItsTop() {
        let app = launch("links")
        defer { app.terminate() }
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 8))
        tap(app.buttons["网站"])
        app.searchFields.firstMatch.tap()
        app.searchFields.firstMatch.typeText("netf")
        tap(row(app, "chooser-row", containing: "Netflix"))
        let clear = app.buttons["移除 Netflix"]
        XCTAssertTrue(clear.wait(for: \.isHittable, toEqual: true, timeout: 5))
        let first = row(app, "connection-row")
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertTrue(first.label.localizedCaseInsensitiveContains("netflix") || first.label.contains("nflx"), first.label)
        XCTAssertGreaterThan(first.frame.minY, clear.frame.maxY)
        // How it is doing stands over its connections, and leads to all that is known of it.
        tap(app.buttons["subject-line"])
        XCTAssertTrue(app.navigationBars["网站"].waitForExistence(timeout: 5))
        back(app, from: "网站")
        tap(clear)
        XCTAssertTrue(clear.waitForNonExistence(timeout: 3))
        XCTAssertTrue(app.buttons["网站"].isHittable)
    }

    @MainActor
    func testTheStatusChoosesWhichConnectionsShow() {
        let app = launch("links")
        defer { app.terminate() }
        let rejected = app.segmentedControls.buttons.matching(NSPredicate(format: "label BEGINSWITH '拦截'")).firstMatch
        tap(rejected)
        XCTAssertTrue(rejected.isSelected)
        let all = app.segmentedControls.buttons.matching(NSPredicate(format: "label BEGINSWITH '全部'")).firstMatch
        let count = Int(rejected.label.split(separator: " ").last ?? "") ?? -1
        XCTAssertTrue(app.buttons.matching(identifier: "connection-row").count == count, rejected.label)
        tap(all)
        XCTAssertGreaterThan(app.buttons.matching(identifier: "connection-row").count, count)
    }

    /// The search stands in the bar as a button and opens a field; what nothing matches can be tested.
    @MainActor
    func testTheSearchOpensFromTheBar() {
        let app = launch("links")
        defer { app.terminate() }
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 8))
        tap(app.navigationBars.buttons["搜索"])
        let field = app.searchFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText("github")
        XCTAssertTrue(row(app, "connection-row", containing: "youtube").waitForNonExistence(timeout: 5))
        XCTAssertTrue(row(app, "connection-row", containing: "github").exists)
        field.typeText("-nowhere.example")
        XCTAssertTrue(app.buttons["测一下 github-nowhere.example"].waitForExistence(timeout: 5))
        tap(app.buttons["清除筛选"])
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 5))
    }

    /// A connection's details narrow the list it is from to what it shares, and the way back out.
    @MainActor
    func testAConnectionNarrowsTheListToItsOutbound() {
        let app = launch("links")
        defer { app.terminate() }
        tap(row(app, "connection-row", containing: "tokyo-naive"))
        tap(app.navigationBars.buttons["连接操作"])
        tap(app.buttons["只看相关连接"].firstMatch)
        tap(app.buttons["tokyo-naive"].firstMatch)
        let remove = app.buttons.matching(NSPredicate(format: "label BEGINSWITH '移除 '")).firstMatch
        tap(remove)
        XCTAssertTrue(remove.waitForNonExistence(timeout: 3))
        XCTAssertTrue(row(app, "connection-row").exists)
    }

    /// The network a list covers and its page stay when another tab was looked at.
    @MainActor
    func testThePageStaysAcrossTabs() {
        let app = launch("links", "-openObject", "exit:tokyo-naive")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["出口"].waitForExistence(timeout: 10))
        tap(app.tabBars.buttons["规则"])
        tap(app.tabBars.buttons["洞察"])
        XCTAssertTrue(app.navigationBars["出口"].waitForExistence(timeout: 5))
        back(app, from: "出口")
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 5))
    }

    // MARK: 发现

    /// A tap or a drag on the chart chooses a stretch of the day; its name, where the period
    /// stood, takes the choice back.
    @MainActor
    func testATapOnTheChartChoosesThatTime() {
        let app = launch("discoveries")
        defer { app.terminate() }
        let plot = app.descendants(matching: .any)["day-plot"].firstMatch, chosen = app.buttons["chosen-bar"]
        XCTAssertTrue(plot.waitForExistence(timeout: 10))
        let frame = plot.frame
        XCTAssertFalse(chosen.exists)
        // At the foot of the bars: the names of problems above them, which open those, move with the time of day.
        plot.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.95)).tap()
        XCTAssertTrue(chosen.waitForExistence(timeout: 3))
        XCTAssertEqual(plot.frame, frame, "the chart moved under the finger")
        let first = chosen.label
        plot.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.95))
            .press(forDuration: 0.4, thenDragTo: plot.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.95)))
        XCTAssertTrue(chosen.waitForExistence(timeout: 3))
        XCTAssertNotEqual(chosen.label, first)
        chosen.tap()
        XCTAssertTrue(chosen.waitForNonExistence(timeout: 3))
        XCTAssertTrue(app.buttons["10 天"].isHittable)
    }

    /// A problem, the connections it had, one of them, and all the way back.
    @MainActor
    func testAProblemLeadsToItsConnections() {
        let app = launch("discoveries")
        defer { app.terminate() }
        tap(row(app, "problem-row", containing: "tokyo-naive"))
        XCTAssertTrue(app.navigationBars["问题"].waitForExistence(timeout: 5))
        let links = row(app, "links-row")
        reveal(links, in: app)
        links.tap()
        tap(row(app, "connection-row"))
        back(app, from: "连接")
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 5))
        back(app, from: "连接")
        back(app, from: "问题")
        XCTAssertTrue(row(app, "problem-row").waitForExistence(timeout: 5))
    }

    /// Another node for the group, and back to the one before.
    @MainActor
    func testANodeIsSwitchedFromItsProblemAndBack() {
        let app = launch("discoveries")
        defer { app.terminate() }
        tap(row(app, "problem-row", containing: "tokyo-naive"))
        let away = app.buttons.matching(NSPredicate(format: "label CONTAINS '换到 '")).firstMatch
        reveal(away, in: app)
        away.tap()
        let undo = app.buttons.matching(NSPredicate(format: "label CONTAINS '换回 '")).firstMatch
        XCTAssertTrue(undo.waitForExistence(timeout: 5))
        undo.tap()
        XCTAssertTrue(undo.waitForNonExistence(timeout: 5))
        XCTAssertTrue(away.waitForExistence(timeout: 5))
    }

    @MainActor
    func testWhatMovedTheMostLeadsToASite() {
        let app = launch("discoveries")
        defer { app.terminate() }
        let site = row(app, "mover-row", containing: "Netflix")
        reveal(site, in: app)
        site.tap()
        XCTAssertTrue(app.navigationBars["网站"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Netflix"].exists)
        let links = row(app, "links-row")
        reveal(links, in: app)
        links.tap()
        XCTAssertTrue(row(app, "connection-row").waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["移除 Netflix"].exists)
    }

    @MainActor
    func testReportPreviewWithoutSharing() {
        let app = launch("discoveries")
        defer { app.terminate() }
        tap(app.navigationBars.buttons["显示"])
        tap(app.buttons["诊断报告"])
        tap(app.buttons["全部脱敏"])
        tap(app.buttons["生成预览"])
        let save = app.buttons["存储文件…"]
        for _ in 0..<3 where !save.waitForExistence(timeout: 2) { app.swipeUp() }
        XCTAssertTrue(save.exists)
        // Another period is another report.
        let week = app.segmentedControls.buttons["7 天"]
        for _ in 0..<3 where !week.isHittable { app.swipeDown() }
        week.tap()
        XCTAssertTrue(save.waitForNonExistence(timeout: 3))
        app.navigationBars["诊断报告"].buttons["完成"].tap()
        XCTAssertTrue(app.navigationBars["诊断报告"].waitForNonExistence(timeout: 3))
    }
}
#endif
