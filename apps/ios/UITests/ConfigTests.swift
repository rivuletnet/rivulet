#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample. No VPN profile, entitlement or external service.
final class ConfigTests: XCTestCase {
    @MainActor
    private func launch(_ sample: String, _ more: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = [sample, "YES", "-tab", "config"] + more
        app.launch()
        XCTAssertTrue(row("测试", in: app).waitForExistence(timeout: 8))
        return app
    }

    @MainActor
    private func row(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    /// Whether nothing is drawn in the gap between the two.
    @MainActor
    private func plain(_ app: XCUIApplication, between above: XCUIElement, and below: XCUIElement) -> Bool {
        RunLoop.current.run(until: .now + 0.6)
        guard let shot = app.screenshot().image.cgImage else { return false }
        let scale = CGFloat(shot.width) / app.frame.width, top = above.frame.maxY + 2, bottom = below.frame.minY - 2
        guard bottom > top, let gap = shot.cropping(to: CGRect(x: 40 * scale, y: top * scale, width: (app.frame.width - 80) * scale, height: (bottom - top) * scale))
        else { return bottom <= top }
        var levels = [UInt8](repeating: 0, count: gap.width * gap.height)
        guard let context = CGContext(data: &levels, width: gap.width, height: gap.height, bitsPerComponent: 8, bytesPerRow: gap.width,
                                      space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue) else { return false }
        context.draw(gap, in: CGRect(x: 0, y: 0, width: gap.width, height: gap.height))
        return (levels.max() ?? 0) - (levels.min() ?? 0) < 24
    }

    @MainActor
    private func tap(_ element: XCUIElement) {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), "\(element)")
        element.tap()
    }

    @MainActor
    private func back(_ app: XCUIApplication) { tap(app.navigationBars.buttons.firstMatch) }

    /// Opened again from the list it was left for, the page is open for the app too, not only on the
    /// screen: the tab still shows it after another one did.
    @MainActor
    func testTheConfigurationsStayOpenTheSecondTime() {
        let app = launch("-sample")
        defer { app.terminate() }
        back(app)
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH '配置'")).firstMatch)
        XCTAssertTrue(row("机场A", in: app).waitForExistence(timeout: 5))
        tap(app.tabBars.buttons["首页"])
        tap(app.tabBars.buttons["更多"])
        XCTAssertTrue(row("机场A", in: app).waitForExistence(timeout: 5))
    }

    /// One of the user's own, not in use, with the VPN off: what is in it, its text and its pages.
    @MainActor
    func testAnotherConfigurationIsReadWhileTheVPNIsOff() {
        let app = launch("-sampleStopped")
        defer { app.terminate() }
        tap(row("测试", in: app))
        let rules = app.buttons.matching(NSPredicate(format: "label BEGINSWITH '规则'")).firstMatch
        XCTAssertTrue(rules.waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["正在读取…"].exists)
        XCTAssertFalse(app.staticTexts["读不到这份配置"].exists)
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = "config-other-stopped"
        picture.lifetime = .keepAlways
        add(picture)
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH '规则'")).firstMatch)
        XCTAssertTrue(app.navigationBars["测试"].waitForNonExistence(timeout: 5))
        back(app)
        XCTAssertTrue(app.navigationBars["测试"].waitForExistence(timeout: 5))
        tap(app.navigationBars.buttons.matching(NSPredicate(format: "label == '更多' AND identifier != 'BackButton'")).firstMatch)
        tap(app.buttons["原文"])
        XCTAssertTrue(app.navigationBars["原文"].waitForExistence(timeout: 5))
    }

    /// The same pages with the VPN off: another one is used, renamed and deleted.
    @MainActor
    func testConfigurationsAreKeptWhileTheVPNIsOff() {
        let app = launch("-sampleStopped")
        defer { app.terminate() }
        XCTAssertEqual(row("日常", in: app).value as? String, "使用中")
        tap(row("测试", in: app))
        tap(app.buttons["使用这份配置"])
        XCTAssertTrue(app.buttons["使用这份配置"].waitForNonExistence(timeout: 5))
        back(app)
        XCTAssertTrue(row("测试", in: app).wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertFalse(row("日常", in: app).isSelected)

        tap(row("机场A", in: app))
        tap(app.navigationBars.buttons["更多"])
        tap(app.buttons["改名…"])
        let name = app.textFields.firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        name.typeText("2")
        tap(app.buttons["好"])
        XCTAssertTrue(app.navigationBars["机场A2"].waitForExistence(timeout: 5))
        tap(app.navigationBars.buttons["更多"])
        tap(app.buttons["删除…"])
        tap(app.buttons["删除"])
        XCTAssertTrue(app.navigationBars["配置"].waitForExistence(timeout: 5))
        XCTAssertTrue(row("机场A2", in: app).waitForNonExistence(timeout: 5))
    }

    /// Put to use, the button goes, and what is above it stays where it was. (It tells how it
    /// goes for less long than a test needs to look.)
    @MainActor
    func testUsingAConfigurationIsSeen() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("测试", in: app))
        let use = app.buttons["使用这份配置"], rules = app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH '规则'")).firstMatch
        XCTAssertTrue(use.waitForExistence(timeout: 5) && rules.exists)
        let place = rules.frame
        XCTAssertTrue(plain(app, between: use, and: app.tabBars.firstMatch), "cut off rows show under the button")
        tap(use)
        XCTAssertTrue(app.staticTexts["正在切换"].waitForNonExistence(timeout: 5) && !use.exists)
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label ENDSWITH '使用中'")).firstMatch.waitForExistence(timeout: 3))
        XCTAssertTrue(app.staticTexts["使用中"].waitForNonExistence(timeout: 5))
        XCTAssertFalse(use.exists)
        XCTAssertEqual(rules.frame, place)
        back(app)
        XCTAssertTrue(row("测试", in: app).wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertFalse(row("日常", in: app).isSelected)
    }

    @MainActor
    func testARefusedUseBringsTheButtonBack() {
        let app = launch("-sample", "-refuse", "profile.switch")
        defer { app.terminate() }
        tap(row("测试", in: app))
        tap(app.buttons["使用这份配置"])
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '切换失败'")).firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["使用这份配置"].isHittable)
        keep(app, "use-refused")
    }

    /// One not in use shows its own changes and goes back to one of them; the other stays in use.
    @MainActor
    func testAnotherConfigurationGoesBackToAnEarlierVersion() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("测试", in: app))
        XCTAssertTrue(app.buttons["使用这份配置"].waitForExistence(timeout: 5))
        let newest = app.staticTexts["当前"]
        for _ in 0..<2 { app.swipeUp() }
        XCTAssertTrue(app.staticTexts["版本记录"].exists && newest.exists)
        keep(app, "other-history")
        let past = app.cells.containing(NSPredicate(format: "label CONTAINS '10 天前'")).firstMatch
        XCTAssertTrue(past.waitForExistence(timeout: 3))
        past.swipeLeft()
        tap(app.buttons["回退"].firstMatch)
        XCTAssertTrue(app.staticTexts["只改回「测试」，正在使用的不变。"].waitForExistence(timeout: 3))
        keep(app, "other-history-asks")
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '回退'")).allElementsBoundByIndex.last!)
        XCTAssertTrue(app.staticTexts["刚刚"].waitForExistence(timeout: 5))
        keep(app, "other-history-back")
        XCTAssertTrue(app.buttons["使用这份配置"].exists)
        back(app)
        XCTAssertFalse(row("测试", in: app).isSelected)
        XCTAssertTrue(row("日常", in: app).isSelected)
    }

    /// The rules of one that is not in use open over its page, and it stays unused.
    @MainActor
    func testAnotherConfigurationsRulesOpenOverItsPage() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("测试", in: app))
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH '规则' AND NOT label BEGINSWITH '规则集'")).firstMatch)
        XCTAssertTrue(app.navigationBars["规则"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.tabBars.buttons["更多"].isSelected)
        tap(app.collectionViews.buttons.firstMatch)
        XCTAssertTrue(app.descendants(matching: .any)["rule-name"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["生效方式"].exists)
        app.descendants(matching: .any)["rule-name"].firstMatch.tap()
        app.descendants(matching: .any)["rule-name"].firstMatch.typeText("x")
        tap(app.navigationBars.buttons.firstMatch)
        tap(app.alerts.buttons["不保存"])
        XCTAssertTrue(app.navigationBars["规则"].waitForExistence(timeout: 5))
        back(app)
        XCTAssertTrue(app.buttons["使用这份配置"].waitForExistence(timeout: 5))
        // The tab has the rules in use.
        tap(app.tabBars.buttons["规则"])
        XCTAssertTrue(app.segmentedControls.firstMatch.waitForExistence(timeout: 5))
        tap(app.tabBars.buttons["更多"])
        XCTAssertTrue(app.buttons["使用这份配置"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["内容"].exists)
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    /// The first change to a subscription asks once, and is saved with the answer.
    @MainActor
    func testTheFirstChangeOfASubscriptionIsSavedWithTheAnswer() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("机场A", in: app))
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH '规则' AND NOT label BEGINSWITH '规则集'")).firstMatch)
        XCTAssertTrue(app.navigationBars["规则"].waitForExistence(timeout: 5))
        tap(app.collectionViews.buttons.firstMatch)
        tap(app.descendants(matching: .any)["rule-name"].firstMatch)
        app.descendants(matching: .any)["rule-name"].firstMatch.typeText("x")
        tap(app.buttons["保存"])
        XCTAssertTrue(app.alerts.buttons["改"].waitForExistence(timeout: 5))
        tap(app.alerts.buttons["取消"])
        XCTAssertTrue(app.alerts.buttons["改"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.descendants(matching: .any)["rule-name"].firstMatch.exists)
        tap(app.buttons["保存"])
        XCTAssertTrue(app.alerts.buttons["改"].waitForExistence(timeout: 5))
        keep(app, "rule-asks")
        tap(app.alerts.buttons["改"])
        XCTAssertTrue(app.buttons["保存"].waitForNonExistence(timeout: 8))
        back(app)
        XCTAssertTrue(app.navigationBars["规则"].exists)
        keep(app, "rule-saved")
    }

    /// A sheet asks on top of itself, and is gone once the change is saved.
    @MainActor
    func testASheetAsksBeforeTheFirstChangeOfASubscription() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("机场A", in: app))
        tap(app.buttons["使用这份配置"])
        XCTAssertTrue(app.buttons["使用这份配置"].waitForNonExistence(timeout: 5))
        tap(app.tabBars.buttons["节点"])
        tap(app.buttons["添加"])
        tap(app.buttons["添加订阅"])
        let address = app.descendants(matching: .any)["first-profile-input"].firstMatch
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label IN {'粘贴', 'Paste'}")).firstMatch.waitForExistence(timeout: 5))
        tap(address)
        address.typeText("https://more.example.com/sub")
        let proceed = app.buttons["继续"]
        if proceed.wait(for: \.isHittable, toEqual: true, timeout: 3) { proceed.tap() }
        tap(app.buttons["添加节点"])
        XCTAssertTrue(app.alerts.buttons["改"].waitForExistence(timeout: 5))
        keep(app, "sheet-asks")
        tap(app.alerts.buttons["改"])
        XCTAssertTrue(app.navigationBars["把节点加进「机场A」"].waitForNonExistence(timeout: 8))
        XCTAssertFalse(app.alerts.buttons["改"].exists)
    }

    /// The text asks before it gives up what was typed.
    @MainActor
    func testTheTextAsksBeforeItIsLeft() {
        let app = launch("-sample")
        defer { app.terminate() }
        tap(row("测试", in: app))
        tap(app.navigationBars.buttons["更多"])
        tap(app.buttons["原文"])
        let text = app.textViews.firstMatch
        tap(text)
        text.typeText("x")
        tap(app.navigationBars.buttons["取消"])
        tap(app.buttons["放弃更改"])
        XCTAssertTrue(app.navigationBars["测试"].waitForExistence(timeout: 5))
    }
}
#endif
