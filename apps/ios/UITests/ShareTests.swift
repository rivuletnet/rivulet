#if targetEnvironment(simulator)
import XCTest

/// A configuration given to someone and taken from someone, with the sample's devices nearby
/// (`SampleShare`): each answers in its own way.
final class ShareTests: XCTestCase {
    private static let passphrase = "k7mp-3xqd-9rwt"
    private static let seen = "附近的人可以分享给这台设备"

    /// As the sample seals.
    private static func sealed(_ name: String, _ text: String) -> String {
        "用 Rivulet 打开：复制整段，粘贴到「导入」\nrivulet-share:" + (try! JSONEncoder().encode([name, text])).base64EncodedString() + "."
    }

    @MainActor
    private func launch(_ share: String, _ more: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-share", share] + (more.contains("-firstRun") ? ["-sampleStopped", "YES", "-links", "none"] : ["-sample", "YES"]) + more
        app.launch()
        return app
    }

    @MainActor
    private func tap(_ element: XCUIElement) {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), "\(element)")
        element.tap()
    }

    @MainActor
    private func shows(_ text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    @MainActor
    private func expect(_ text: String, in app: XCUIApplication) {
        XCTAssertTrue(shows(text, in: app).waitForExistence(timeout: 8), text)
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    @MainActor
    private func openShare(_ app: XCUIApplication) {
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '日常'")).firstMatch)
        tap(app.navigationBars.buttons["更多"])
        tap(app.buttons["分享…"])
        XCTAssertTrue(app.navigationBars["分享「日常」"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testNobodyIsNearby() {
        let app = launch("alone", "-tab", "config")
        defer { app.terminate() }
        openShare(app)
        expect("让对方在「配置」里点「+」，打开「导入」", in: app)
        XCTAssertTrue(app.buttons["share-passphrase"].waitForExistence(timeout: 5))
        expect("口令另外告诉对方", in: app)
        keep(app, "share-alone")
        tap(app.buttons["share-passphrase"])
        tap(app.buttons["发送…"])
        // The system's sheet.
        let sheet = app.otherElements["ActivityListView"].firstMatch
        XCTAssertTrue(sheet.waitForExistence(timeout: 8))
        keep(app, "share-send")
    }

    @MainActor
    func testEachDeviceAnswersInItsRow() {
        let app = launch("near", "-tab", "config")
        defer { app.terminate() }
        openShare(app)
        let phone = shows("小雨的 iPhone", in: app)
        tap(phone)
        expect("等对方接收", in: app)
        expect("4821", in: app)
        keep(app, "share-waiting")
        // Another tap takes it back.
        tap(phone)
        XCTAssertTrue(shows("等对方接收", in: app).waitForNonExistence(timeout: 5))
        tap(shows("客厅的 Mac", in: app))
        expect("已发给对方", in: app)
        tap(shows("书房电脑", in: app))
        expect("对方没有接收", in: app)
        tap(shows("旧手机", in: app))
        expect("对方的版本不同，更新后再试", in: app)
        keep(app, "share-answers")
    }

    @MainActor
    func testTheLocalNetworkIsNotAllowed() {
        let app = launch("denied", "-tab", "config")
        defer { app.terminate() }
        openShare(app)
        expect("不能访问本地网络", in: app)
        XCTAssertTrue(app.buttons["去设置"].exists)
        XCTAssertFalse(shows("让对方在「配置」里点「+」，打开「导入」", in: app).exists)
        keep(app, "share-denied")
        // The page that takes one in says it in the place of who can see it.
        tap(app.navigationBars.buttons["关闭"])
        app.terminate()
        app.launchArguments += ["-import", "YES"]
        app.launch()
        expect("不能访问本地网络", in: app)
        XCTAssertTrue(app.buttons["去设置"].exists)
        XCTAssertFalse(shows(Self.seen, in: app).exists)
        keep(app, "import-denied")
    }

    /// Only the page that takes a configuration in can be seen by others, and not the one that adds nodes.
    @MainActor
    func testOnlyTheImportPageIsSeen() {
        let app = launch("offers", "-tab", "nodes")
        defer { app.terminate() }
        // The sample's phone offers as soon as it sees this one.
        let question = app.alerts.firstMatch
        XCTAssertFalse(question.waitForExistence(timeout: 4))
        tap(app.navigationBars.buttons["添加"])
        tap(app.buttons["添加订阅"])
        XCTAssertTrue(app.textFields["first-profile-input"].waitForExistence(timeout: 5))
        XCTAssertFalse(question.waitForExistence(timeout: 3))
        XCTAssertFalse(shows(Self.seen, in: app).exists)
        app.terminate()
        app.launchArguments = ["-share", "offers", "-sample", "YES", "-tab", "config", "-import", "YES"]
        app.launch()
        XCTAssertTrue(question.waitForExistence(timeout: 8))
        question.buttons["不要"].tap()
        expect(Self.seen, in: app)
    }

    @MainActor
    func testTheImportPageSaysWhoCanGive() {
        let app = launch("alone", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        expect(Self.seen, in: app)
        keep(app, "import-seen")
    }

    /// Accepted, it becomes another configuration that is not used until asked, and the import page goes.
    @MainActor
    func testAnOfferIsKeptBesideTheOthers() {
        let app = launch("offers", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        let question = app.alerts["小雨的 iPhone 想分享「日常」给你"]
        XCTAssertTrue(question.waitForExistence(timeout: 8))
        XCTAssertTrue(shows("4821", in: app).exists && shows("和对方屏幕上的数字一样再接收", in: app).exists)
        keep(app, "offer")
        question.buttons["接收"].tap()
        expect("已存为「日常 2」", in: app)
        keep(app, "offer-kept")
        XCTAssertTrue(app.navigationBars.buttons["关闭"].waitForNonExistence(timeout: 5))
        tap(app.buttons["使用"].firstMatch)
        expect("已导入，正在用「日常 2」", in: app)
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '日常 2'")).firstMatch.wait(for: \.isSelected, toEqual: true, timeout: 5))
    }

    @MainActor
    func testAnOfferTakenBackIsGone() {
        let app = launch("withdraws", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 8))
        XCTAssertTrue(app.alerts.firstMatch.waitForNonExistence(timeout: 8))
        tap(app.navigationBars.buttons["关闭"])
    }

    @MainActor
    func testAnOfferThatBreaksOffSaysSo() {
        let app = launch("breaks", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        let question = app.alerts.firstMatch
        XCTAssertTrue(question.waitForExistence(timeout: 8))
        question.buttons["接收"].tap()
        expect("没收完，请对方再发一次", in: app)
    }

    @MainActor
    private func type(_ passphrase: String, in app: XCUIApplication) {
        let field = app.textFields["passphrase"]
        tap(field)
        field.typeText(passphrase + "\n")
    }

    @MainActor
    private func paste(_ text: String, in app: XCUIApplication) {
        tap(app.buttons.matching(NSPredicate(format: "label IN {'粘贴', 'Paste'}")).firstMatch)
        XCTAssertTrue(app.textFields["passphrase"].waitForExistence(timeout: 8))
    }

    @MainActor
    func testAPastedShareAsksForItsPassphrase() {
        let text = Self.sealed("日常", #"{"nodes": [], "final": "direct"}"#)
        UIPasteboard.general.string = text
        let app = launch("alone", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        paste(text, in: app)
        type("nope", in: app)
        expect("口令不对", in: app)
        keep(app, "passphrase")
        tap(app.buttons["清除"])
        paste(text, in: app)
        type(" K7MP 3xqd9rwt", in: app)
        tap(app.buttons["导入"])
        XCTAssertTrue(app.navigationBars["日常 2"].waitForExistence(timeout: 8))
        expect("已导入，正在用「日常 2」", in: app)
    }

    @MainActor
    func testAShareCutShortIsAskedForAgain() {
        let text = String(Self.sealed("日常", "{}").dropLast(9))
        UIPasteboard.general.string = text
        let app = launch("alone", "-tab", "config", "-import", "YES")
        defer { app.terminate() }
        paste(text, in: app)
        type(Self.passphrase, in: app)
        expect("内容不完整，请对方重发", in: app)
    }

    /// Without a configuration what comes is the first one, and the guide goes on with it.
    @MainActor
    func testTheFirstConfigurationComesFromNearby() {
        let app = launch("offers", "-firstRun", "YES", "-vpn", "connects")
        defer { app.terminate() }
        let question = app.alerts.firstMatch
        XCTAssertTrue(question.waitForExistence(timeout: 8))
        keep(app, "guide-offer")
        question.buttons["接收"].tap()
        expect("连接网络", in: app)
        expect("日常", in: app)
        keep(app, "guide-kept")
        tap(app.buttons["启动"])
        expect("已连接", in: app)
    }

    @MainActor
    func testTheGuideAsksForThePassphrase() {
        let text = Self.sealed("家里", #"{"nodes": [], "final": "direct"}"#)
        UIPasteboard.general.string = text
        let app = launch("alone", "-firstRun", "YES", "-vpn", "connects")
        defer { app.terminate() }
        paste(text, in: app)
        type(Self.passphrase, in: app)
        expect("连接网络", in: app)
        expect("家里", in: app)
    }
}
#endif
