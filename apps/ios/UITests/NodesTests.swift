#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample kernel. No VPN profile, entitlement or external service.
final class NodesTests: XCTestCase {
    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-tab", "nodes"] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func button(_ app: XCUIApplication, _ prefix: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    @MainActor
    private func tap(_ element: XCUIElement, _ message: String = "") {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), message)
        element.tap()
    }

    @MainActor
    func testATileSwitchesItsGroup() {
        let app = launch()
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["添加"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["全部测速"].exists)
        tap(button(app, "proxy"))
        XCTAssertTrue(app.navigationBars["proxy"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["测速"].isHittable)
        let other = button(app, "hk-naive")
        XCTAssertTrue(other.waitForExistence(timeout: 5))
        XCTAssertFalse(other.isSelected)
        tap(other)
        XCTAssertTrue(other.wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertFalse(button(app, "tokyo-naive").isSelected)
    }

    /// Among all nodes, too, with the VPN off as with it on; what else there is to do with a
    /// node is in its menu.
    @MainActor
    func testATapUsesANodeAmongAll() {
        for stopped in ["NO", "YES"] {
            let app = launch("-sampleStopped", stopped, "-nodesScope", "all")
            let (used, other) = (button(app, "tokyo-naive"), button(app, "hk-naive"))
            XCTAssertTrue(used.waitForExistence(timeout: 8))
            XCTAssertFalse(app.buttons["测速"].exists)
            XCTAssertTrue(used.isSelected)
            XCTAssertFalse(button(app, "direct").exists || button(app, "block").exists)
            tap(other)
            XCTAssertTrue(other.wait(for: \.isSelected, toEqual: true, timeout: 5))
            XCTAssertFalse(used.isSelected || app.navigationBars["编辑节点"].exists)
            keep(app, "all-nodes-\(stopped)")
            other.press(forDuration: 1)
            XCTAssertTrue(button(app, "编辑").waitForExistence(timeout: 5))
            XCTAssertEqual(app.buttons["测速"].exists, stopped == "NO")
            app.terminate()
        }
    }

    @MainActor
    func testAllNodesNarrowToOneOrigin() {
        let app = launch()
        defer { app.terminate() }
        tap(button(app, "全部节点"))
        XCTAssertTrue(button(app, "tokyo-naive").waitForExistence(timeout: 5))
        tap(button(app, "订阅"))
        XCTAssertTrue(button(app, "tokyo-naive").waitForNonExistence(timeout: 5))
    }

    /// The library adds to the draft; nothing is saved until 保存.
    @MainActor
    func testTheLibraryAddsAMemberToTheGroup() {
        let app = launch("-editNode", "proxy")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["编辑组"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["保存"].exists)
        tap(app.buttons["添加成员"])
        XCTAssertTrue(app.navigationBars["成员库"].waitForExistence(timeout: 5))
        tap(button(app, "hk-ss"))
        tap(app.buttons["完成"])
        XCTAssertTrue(app.staticTexts["hk-ss"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["保存"].waitForExistence(timeout: 5))
    }

    /// A subscription is a member among the others: it is dragged to its place, and says how
    /// many of its nodes the group takes.
    @MainActor
    func testASubscriptionTakesItsPlaceAmongTheMembers() {
        let app = launch("-editNode", "proxy")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["编辑组"].waitForExistence(timeout: 15))
        tap(app.buttons["添加成员"])
        XCTAssertTrue(app.navigationBars["成员库"].waitForExistence(timeout: 5))
        for _ in 0..<4 where !button(app, "US 01").isHittable { app.swipeUp() }
        for node in ["HK 01", "JP 01"] { tap(button(app, node), node) }
        tap(app.buttons["完成"])
        let row = button(app, "airport")
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertTrue(row.label.contains("2 / 5"), row.label)
        let target = app.staticTexts["tokyo-snell6"]
        button(app, "对airport").press(forDuration: 0.6, thenDragTo: target)
        let above = expectation(for: NSPredicate { _, _ in row.frame.midY < target.frame.midY }, evaluatedWith: nil)
        wait(for: [above], timeout: 5)
        XCTAssertTrue(app.buttons["保存"].isEnabled)
        keep(app, "group-places")
        tap(app.buttons["筛选节点，airport"])
        XCTAssertTrue(app.navigationBars["筛选节点"].waitForExistence(timeout: 5))
        keep(app, "group-filter")
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    /// The import's own page, which says where the nodes go; following a device makes a
    /// configuration, and is not there.
    @MainActor
    func testNodesAreAddedToTheConfigurationInUse() {
        let app = launch()
        defer { app.terminate() }
        tap(app.buttons["添加"])
        tap(app.buttons["添加订阅"])
        XCTAssertTrue(app.navigationBars["把节点加进「日常」"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["选择文件"].exists)
        XCTAssertFalse(app.buttons["跟随另一台电脑"].exists)
        let address = app.descendants(matching: .any)["first-profile-input"].firstMatch
        tap(address)
        address.typeText("https://more.example.com/sub")
        let proceed = app.buttons["继续"]
        if proceed.wait(for: \.isHittable, toEqual: true, timeout: 3) { proceed.tap() }
        tap(app.buttons["添加节点"])
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label ENDSWITH '个节点加进「日常」'")).firstMatch.waitForExistence(timeout: 8))
        XCTAssertFalse(app.navigationBars["把节点加进「日常」"].exists)
        keep(app, "nodes-added")
    }

    /// An editor opened from a list closes back to it, and asks before it drops changes.
    /// Another tab in between keeps both the changes and the question.
    @MainActor
    func testAnUnsavedNodeSurvivesAnotherTab() {
        let app = launch("-nodesScope", "all")
        defer { app.terminate() }
        let node = button(app, "tokyo-naive")
        XCTAssertTrue(node.wait(for: \.isHittable, toEqual: true, timeout: 8))
        node.press(forDuration: 1)
        tap(button(app, "编辑"))
        XCTAssertTrue(app.navigationBars["编辑节点"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["取消"].exists)
        let group = app.switches["udp"]
        for _ in 0..<4 where !group.exists || group.frame.maxY > app.tabBars.firstMatch.frame.minY { app.swipeUp() }
        group.switches.firstMatch.tap()
        XCTAssertTrue(app.buttons["取消"].waitForExistence(timeout: 5))
        app.tabBars.buttons["规则"].tap()
        XCTAssertTrue(app.buttons["添加规则"].waitForExistence(timeout: 5))
        app.tabBars.buttons["节点"].tap()
        XCTAssertTrue(app.navigationBars["编辑节点"].waitForExistence(timeout: 5))
        tap(app.buttons["取消"])
        tap(app.buttons["放弃更改"])
        XCTAssertTrue(app.navigationBars["全部节点"].waitForExistence(timeout: 5))
        XCTAssertTrue(node.isHittable)
    }

    @MainActor
    func testAnUnsavedGroupSurvivesAnotherTab() {
        let app = launch("-editNode", "proxy")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["编辑组"].waitForExistence(timeout: 15))
        let name = app.textFields["名字"]
        tap(name)
        name.typeText("x\n")
        app.tabBars.buttons["规则"].tap()
        XCTAssertTrue(app.buttons["添加规则"].waitForExistence(timeout: 5))
        app.tabBars.buttons["节点"].tap()
        XCTAssertTrue(app.buttons["保存"].waitForExistence(timeout: 5))
        tap(app.buttons["取消"])
        XCTAssertTrue(app.buttons["放弃更改"].waitForExistence(timeout: 5))
    }

    /// The question comes over the page it was asked from.
    @MainActor
    func testDeletingAsksOverTheListOfNodes() {
        let app = launch("-nodesScope", "all")
        defer { app.terminate() }
        let node = button(app, "hk-ss")
        XCTAssertTrue(node.wait(for: \.isHittable, toEqual: true, timeout: 8))
        node.press(forDuration: 1)
        tap(button(app, "删除"))
        XCTAssertTrue(app.staticTexts["删除「hk-ss」？"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testRefusedSubscriptionKeepsTheLastContent() {
        let app = launch("-sources", "refused")
        defer { app.terminate() }
        let row = button(app, "airport")
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        XCTAssertTrue(row.label.contains("服务器拒绝了请求，仍在用 5 天前的内容"), row.label)
        XCTAssertFalse(row.label.contains("更新失败"))
    }

    /// Without opening its settings, and after a word on what goes with it.
    @MainActor
    func testASourceIsDeletedFromItsMenu() {
        let app = launch()
        defer { app.terminate() }
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'airport'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        while !row.isHittable { app.swipeUp() }
        row.press(forDuration: 1)
        keep(app, "source-menu")
        tap(app.buttons["删除这个来源…"])
        let asked = app.alerts["删除「airport」？"]
        XCTAssertTrue(asked.waitForExistence(timeout: 5))
        keep(app, "source-delete")
        XCTAssertTrue(asked.buttons["取消"].exists)
    }

    /// 测速 is for what the search left: the bar that holds it stays while searching.
    @MainActor
    func testSearchingKeepsTheBar() {
        let app = launch("-nodesScope", "all")
        defer { app.terminate() }
        let search = app.searchFields.firstMatch
        tap(search)
        search.typeText("hk")
        XCTAssertTrue(button(app, "tokyo-naive").waitForNonExistence(timeout: 5))
        XCTAssertTrue(button(app, "测").isHittable)
    }

    /// Dropping the changes takes the row away under its own field.
    @MainActor
    func testDroppingCleaningChangesWhileTyping() {
        let app = launch("-openSource", "airport", "-sourceTab", "cleaning")
        defer { app.terminate() }
        let fields = app.textFields
        XCTAssertTrue(app.buttons["替换"].waitForExistence(timeout: 15))
        let rows = fields.count
        tap(app.buttons["替换"])
        XCTAssertTrue(fields.element(boundBy: rows).waitForExistence(timeout: 5))
        tap(fields.element(boundBy: rows))
        fields.element(boundBy: rows).typeText("abc")
        tap(app.buttons["取消"])
        tap(app.buttons["放弃更改"])
        XCTAssertEqual(app.state, .runningForeground)
        XCTAssertTrue(app.navigationBars["订阅"].waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testThePagesWhileNothingRuns() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-tab", "nodes"]
        app.launch()
        defer { app.terminate() }
        // What the configuration holds is there; nothing can be tested or timed.
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'proxy'")).firstMatch.waitForExistence(timeout: 8))
        XCTAssertFalse(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS ' ms'")).firstMatch.exists)
        tap(app.tabBars.buttons["规则"])
        XCTAssertTrue(app.staticTexts["example sites"].firstMatch.waitForExistence(timeout: 5))
        // The connections are the running kernel's.
        tap(app.tabBars.buttons["洞察"])
        XCTAssertTrue(app.staticTexts["VPN 未连接"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["启动"].firstMatch.exists)
    }
}
#endif
