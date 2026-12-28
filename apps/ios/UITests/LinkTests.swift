#if targetEnvironment(simulator)
import XCTest

/// Pairing, following and 允许接入 on the sample kernel, whose Mac is made up. The camera and
/// the system's answer about the local network are stand-ins: the Simulator has neither.
final class LinkTests: XCTestCase {
    private static let code = "rivulet://pair?v=1&k=c2FtcGxl&s=c2VjcmV0&p=9443&a=192.0.2.10&n=%E4%B9%A6%E6%88%BF%E7%9A%84%20Mac"

    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = arguments
        app.launch()
        return app
    }

    @MainActor
    private func tap(_ element: XCUIElement, _ message: String = "") {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), message)
        element.tap()
    }

    /// A row's words and its figure are one element, or two.
    @MainActor
    private func shows(_ text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch
    }

    /// The camera reads the Mac's code; its configuration is the phone's first.
    @MainActor
    func testTheFirstConfigurationComesFromAMac() {
        let app = launch("-sampleStopped", "YES", "-links", "none", "-firstRun", "YES", "-camera", "code")
        defer { app.terminate() }
        tap(app.buttons["跟随另一台电脑"])
        let bar = app.navigationBars["配对"]
        XCTAssertTrue(bar.waitForExistence(timeout: 5))
        XCTAssertFalse(bar.buttons["配对"].isEnabled)
        // The page under the sheet has one too.
        tap(app.buttons.matching(identifier: "扫码").element(boundBy: 1))
        tap(app.buttons["相机"])
        XCTAssertTrue(app.staticTexts["书房的 Mac"].waitForExistence(timeout: 5))
        tap(bar.buttons["配对"])
        XCTAssertTrue(app.navigationBars["书房的 Mac"].waitForExistence(timeout: 5))
        tap(app.buttons["跟随「日常」"])
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 8))
        XCTAssertTrue(shows("日常", in: app).exists)
    }

    /// Without the local network nothing can be reached; the page says so and leads to the
    /// system's settings. A refused camera leaves pasting.
    @MainActor
    func testWhatTheSystemRefusesLeadsToItsSettings() {
        let app = launch(
            "-sampleStopped", "YES", "-tab", "devices", "-camera", "refused", "-localNetwork", "denied",
            "-pair", "rivulet://pair?v=1&s=away&a=192.0.2.10&n=Mac")
        defer { app.terminate() }
        tap(app.navigationBars["配对"].buttons["配对"])
        XCTAssertTrue(app.staticTexts["连不上 Mac"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["局域网连不上"].exists)
        XCTAssertTrue(app.buttons["去设置"].isHittable)
        tap(app.buttons["清除"])
        XCTAssertFalse(app.staticTexts["局域网连不上"].exists)
        tap(app.buttons["扫码"])
        XCTAssertTrue(app.staticTexts["没有相机权限"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["去设置"].isHittable)
        let field = app.descendants(matching: .any)["pair-code"].firstMatch
        tap(field)
        field.typeText("https://example.com")
        XCTAssertTrue(app.staticTexts["不是配对码"].waitForExistence(timeout: 5))
    }

    /// The system's camera opens the app with the code; pairing still waits for the user. With a
    /// configuration already, it ends at that device.
    @MainActor
    func testACodeFromTheSystemsCameraOpensThePage() {
        let app = launch("-sample", "YES", "-links", "none")
        defer { app.terminate() }
        XCTAssertTrue(app.tabBars.firstMatch.waitForExistence(timeout: 8))
        app.open(URL(string: Self.code)!)
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        for title in ["打开", "Open"] where springboard.buttons[title].waitForExistence(timeout: 2) { springboard.buttons[title].tap(); break }
        XCTAssertTrue(app.navigationBars["配对"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["书房的 Mac"].exists)
        tap(app.navigationBars["配对"].buttons["配对"])
        XCTAssertTrue(app.navigationBars["书房的 Mac"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.switches["允许接入"].waitForExistence(timeout: 5))
    }

    /// 配对… ends at the device, whose configurations are there once it allows following; the
    /// configurations' own menu goes on to choosing one.
    @MainActor
    func testPairingAloneAsksForNoConfiguration() {
        let app = launch("-sample", "YES", "-links", "none", "-tab", "devices", "-pair", Self.code)
        defer { app.terminate() }
        tap(app.navigationBars["配对"].buttons["配对"])
        XCTAssertTrue(app.navigationBars["书房的 Mac"].waitForExistence(timeout: 8))
        XCTAssertTrue(shows("书房的 Mac 没有打开允许跟随", in: app).waitForExistence(timeout: 5))
        XCTAssertTrue(shows("rivulet devices allow-follow", in: app).exists)
        XCTAssertFalse(app.switches["允许跟随"].exists)

        tap(app.navigationBars["书房的 Mac"].buttons.firstMatch)
        tap(app.navigationBars["已配对设备"].buttons.firstMatch)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '配置'")).firstMatch)
        tap(app.buttons["添加配置"])
        tap(app.buttons["跟随另一台电脑…"])
        XCTAssertTrue(app.navigationBars["配对"].waitForExistence(timeout: 5))
        let field = app.descendants(matching: .any)["pair-code"].firstMatch
        tap(field)
        field.typeText(Self.code + "\n")
        tap(app.navigationBars["配对"].buttons["配对"])
        tap(app.buttons["跟随「日常」"])
        XCTAssertTrue(shows("已跟随「日常」", in: app).waitForExistence(timeout: 8))
    }

    /// The rules and groups of a followed configuration are the Mac's; what was added here can
    /// be changed. After 停止跟随 all of it is the phone's.
    @MainActor
    func testAFollowedConfigurationIsReadUntilItStops() {
        let app = launch("-sample", "YES", "-follow", "current", "-tab", "rules")
        defer { app.terminate() }
        let rule = app.buttons.matching(NSPredicate(format: "label CONTAINS 'cn sites'")).firstMatch
        XCTAssertTrue(rule.waitForExistence(timeout: 8))
        rule.press(forDuration: 0.8)
        XCTAssertTrue(app.buttons["拷贝规则"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["在上面加注释"].exists)
        XCTAssertFalse(app.buttons["删除…"].exists)
        tap(app.buttons["拷贝规则"])
        XCTAssertTrue(app.buttons["添加规则"].waitForExistence(timeout: 5))

        tap(app.tabBars.buttons["节点"])
        tap(app.buttons["添加"])
        XCTAssertTrue(app.buttons["添加订阅"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["添加节点"].exists)
        XCTAssertFalse(app.buttons["新建组"].exists)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)).tap()

        tap(app.tabBars.buttons["更多"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '配置'")).firstMatch)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '日常'")).firstMatch)
        XCTAssertTrue(shows("已是最新", in: app).waitForExistence(timeout: 5))
        // The text is the whole of it, not the file that says whom it follows.
        tap(app.navigationBars.buttons["更多"])
        XCTAssertTrue(app.buttons["分享…"].waitForExistence(timeout: 5))
        tap(app.buttons["原文"])
        let text = app.textViews.firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.lifetime = .keepAlways
        add(picture)
        let whole = text.value as? String ?? ""
        XCTAssertTrue(whole.contains("\"rules\"") && !whole.contains("\"follow\""))
        app.navigationBars.buttons.firstMatch.tap()
        tap(app.buttons["停止跟随…"])
        tap(app.buttons["停止跟随"])
        XCTAssertTrue(shows("已是最新", in: app).waitForNonExistence(timeout: 5))
        tap(app.tabBars.buttons["规则"])
        XCTAssertTrue(app.buttons["添加规则"].waitForExistence(timeout: 5))
    }

    @MainActor
    private func toggle(_ name: String, in app: XCUIApplication) -> XCUIElement {
        let toggle = app.switches[name]
        for _ in 0..<4 where !toggle.isHittable { app.swipeUp() }
        return toggle
    }

    /// What has no effect opens as the phone has it, not the Mac's of the same name, to be
    /// renamed and put into other groups.
    @MainActor
    func testWhatHasNoEffectOpensAsAddedHere() {
        let app = launch("-sample", "YES", "-follow", "refused", "-tab", "config")
        defer { app.terminate() }
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '日常'")).firstMatch)
        let rows = app.buttons.matching(NSPredicate(format: "label CONTAINS '名字和对方的重复'"))
        tap(rows.matching(NSPredicate(format: "label CONTAINS 'hk-naive'")).firstMatch)
        XCTAssertTrue(app.navigationBars["编辑节点"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.textFields.matching(NSPredicate(format: "value == 'mine.example.net'")).firstMatch.waitForExistence(timeout: 5))
        tap(app.staticTexts["hk-naive"])
        app.typeText("-2\n")
        let udp = toggle("udp", in: app)
        XCTAssertEqual(udp.value as? String, "0")
        udp.switches.firstMatch.tap()
        tap(app.buttons["保存"])
        XCTAssertTrue(app.navigationBars["编辑节点"].waitForNonExistence(timeout: 8))

        // Its page is still there.
        tap(app.tabBars.buttons["更多"])
        tap(rows.matching(NSPredicate(format: "label CONTAINS 'airport'")).firstMatch)
        XCTAssertTrue(app.staticTexts["mine.example.net"].firstMatch.waitForExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["在这些组里"].exists)
        XCTAssertFalse(app.buttons["更新"].exists)
    }

    /// A subscription added here goes into a group of the Mac's in its settings.
    @MainActor
    func testASubscriptionGoesIntoAGroupOfTheMac() {
        let app = launch("-sample", "YES", "-follow", "current", "-tab", "nodes")
        defer { app.terminate() }
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'airport'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        row.press(forDuration: 1)
        tap(app.buttons["编辑订阅…"])
        XCTAssertTrue(app.staticTexts["在这些组里"].waitForExistence(timeout: 8))
        let udp = toggle("udp", in: app)
        XCTAssertEqual(udp.value as? String, "0")
        XCTAssertFalse(app.buttons["保存"].exists)
        udp.switches.firstMatch.tap()
        XCTAssertEqual(udp.value as? String, "1")
        XCTAssertTrue(app.buttons["保存"].isEnabled)
        tap(app.buttons["保存"])
        XCTAssertTrue(app.buttons["保存"].waitForNonExistence(timeout: 8))
    }

    /// Home tells that the Mac looks, and ends it there; the device's page lets it in again.
    @MainActor
    func testHomeTellsWhoLooksAndEndsIt() {
        let app = launch("-sample", "YES", "-links", "viewing", "-notices", "none", "-homeOpen", "notices")
        defer { app.terminate() }
        let looks = app.staticTexts["正在查看这台设备"]
        XCTAssertTrue(looks.waitForExistence(timeout: 5))
        tap(app.buttons["不再允许"])
        XCTAssertTrue(looks.waitForNonExistence(timeout: 5))
        tap(app.tabBars.buttons["更多"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '已配对设备'")).firstMatch)
        tap(app.buttons.matching(NSPredicate(format: "label CONTAINS '书房的 Mac'")).firstMatch)
        let access = app.switches["允许接入"]
        XCTAssertTrue(access.waitForExistence(timeout: 5))
        XCTAssertEqual(access.value as? String, "0")
        XCTAssertFalse(shows("最近查看", in: app).exists)
        access.switches.firstMatch.tap()
        XCTAssertTrue(shows("最近查看", in: app).waitForExistence(timeout: 5))
        XCTAssertEqual(access.value as? String, "1")
    }

    /// Which way each may look, and who does now, is on every row.
    @MainActor
    func testTheListTellsWhichWay() {
        let app = launch("-sample", "YES", "-links", "viewing", "-notices", "none", "-tab", "devices")
        defer { app.terminate() }
        func row(_ name: String, _ has: String..., without: String...) {
            let words = [NSPredicate(format: "label BEGINSWITH %@", name)] + has.map { NSPredicate(format: "label CONTAINS %@", $0) }
                + without.map { NSPredicate(format: "NOT label CONTAINS %@", $0) }
            XCTAssertTrue(app.buttons.matching(NSCompoundPredicate(andPredicateWithSubpredicates: words)).firstMatch.waitForExistence(timeout: 5),
                          app.buttons.matching(words[0]).firstMatch.label)
        }
        row("书房的 Mac", "正在查看", "允许接入")
        row("书房的电脑", "允许接入", without: "正在查看")
        row("家里的服务器", "可以查看", without: "允许接入")
    }

    /// A device is renamed and removed on its page, which closes with it.
    @MainActor
    func testADeviceIsRenamedAndRemoved() {
        let app = launch("-sample", "YES", "-links", "paired", "-tab", "devices", "-device", "YES")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["书房的 Mac"].waitForExistence(timeout: 8))
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '名字'")).firstMatch)
        let field = app.alerts.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText(" 2")
        tap(app.alerts.buttons["好"])
        XCTAssertTrue(app.navigationBars["书房的 Mac 2"].waitForExistence(timeout: 5))
        tap(app.buttons["移除设备…"])
        tap(app.buttons["移除"])
        XCTAssertTrue(app.navigationBars["已配对设备"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["配对…"].exists)
        XCTAssertFalse(app.staticTexts["书房的 Mac 2"].exists)
    }

    /// A Mac out of reach cannot list its configurations: why and what to do stay, in place of a
    /// spinner that begins again.
    @MainActor
    func testADeviceThatIsAwaySaysWhy() {
        let app = launch("-sample", "YES", "-links", "lost", "-tab", "devices")
        defer { app.terminate() }
        tap(shows("书房的 Mac", in: app))
        let reason = shows("连不上", in: app)
        XCTAssertTrue(reason.waitForExistence(timeout: 5))
        XCTAssertTrue(shows("看看 书房的 Mac 是不是开着", in: app).exists)
        XCTAssertFalse(reason.wait(for: \.exists, toEqual: false, timeout: 2))
        XCTAssertFalse(app.activityIndicators.firstMatch.exists)
    }

    /// Nothing more is asked of a Mac that removed this phone: only removing it here is left.
    @MainActor
    func testADeviceThatRemovedThisPhoneIsOnlyRemoved() {
        let app = launch("-sample", "YES", "-links", "removed", "-tab", "devices")
        defer { app.terminate() }
        XCTAssertTrue(shows("书房的 Mac 移除了这台设备", in: app).waitForExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["已配对设备"].exists)
        tap(shows("书房的 Mac", in: app))
        XCTAssertTrue(shows("移除了这台设备", in: app).waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["移除设备…"].exists)
        XCTAssertFalse(app.switches["允许接入"].exists)
    }
}
#endif
