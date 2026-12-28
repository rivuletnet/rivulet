#if targetEnvironment(simulator)
import XCTest

/// The first use on the sample kernel: an address with `fail` in it cannot be downloaded, any
/// other gives the sample's configuration, and `-vpn` says what starting the VPN comes to.
final class FirstRunTests: XCTestCase {
    private static let address = "https://sub.example.com/clash"

    @MainActor
    private func launch(vpn: String = "connects", _ more: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-links", "none", "-firstRun", "YES", "-vpn", vpn] + more
        app.launch()
        XCTAssertTrue(app.staticTexts["从哪里开始？"].waitForExistence(timeout: 8))
        return app
    }

    @MainActor
    private func field(_ app: XCUIApplication) -> XCUIElement { app.descendants(matching: .any)["first-profile-input"].firstMatch }

    @MainActor
    private func tap(_ element: XCUIElement) {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), "\(element)")
        element.tap()
    }

    @MainActor
    private func type(_ text: String, in app: XCUIApplication) {
        tap(field(app))
        field(app).typeText(text)
    }

    /// Reads what was typed. Typing that arrives in one piece is a paste, and read already.
    @MainActor
    private func proceed(_ app: XCUIApplication) {
        let button = app.buttons["继续"]
        if button.wait(for: \.isHittable, toEqual: true, timeout: 3) { button.tap() }
    }

    /// An address that is pasted is read without another tap; then nothing but the three steps.
    @MainActor
    func testAPastedAddressLeadsThroughTheThreeSteps() {
        UIPasteboard.general.string = Self.address
        let app = launch()
        defer { app.terminate() }
        tap(app.buttons.matching(NSPredicate(format: "label IN {'粘贴', 'Paste'}")).firstMatch)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS '条规则'")).firstMatch.exists)
        tap(app.buttons["启动"])
        XCTAssertTrue(app.staticTexts["已连接"].waitForExistence(timeout: 8))
        // Ticked when this phone has already said yes.
        let notify = app.buttons.matching(NSPredicate(format: "label BEGINSWITH '出问题时通知我'")).firstMatch
        XCTAssertTrue(notify.waitForExistence(timeout: 5))
        XCTAssertTrue(app.switches["保持连接"].exists)
        tap(app.buttons["进入首页"])
        XCTAssertTrue(app.tabBars.firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["继续设置"].exists)
    }

    /// From the guide to a connection, sent another way: on a configuration that follows a provider.
    @MainActor
    func testTheFirstConnectionIsSentElsewhere() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sampleStopped", "YES", "-links", "none", "-firstRun", "YES", "-guide", "connect", "-vpn", "connects", "-insightMode", "links"]
        app.launch()
        defer { app.terminate() }
        tap(app.buttons["进入首页"])
        tap(app.tabBars.buttons["洞察"])
        let row = app.descendants(matching: .any).matching(NSPredicate(format: "identifier == 'connection-row' AND label CONTAINS 'www.example.com'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        row.press(forDuration: 1)
        tap(app.buttons["更改走向…"])
        tap(app.navigationBars.buttons["更改"])
        XCTAssertTrue(app.buttons["撤销"].waitForExistence(timeout: 3))
    }

    /// Tailscale is set up from the guide, which stays; it is added by the login alone, and
    /// ticked once that came through.
    @MainActor
    func testTailscaleLogsInFromTheGuide() {
        let app = launch(vpn: "connects", "-endpoints", "none", "-tailscale", "passes")
        defer { app.terminate() }
        type(Self.address, in: app)
        proceed(app)
        tap(app.buttons["启动"])
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tailscale'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        tap(row)
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS '私人网络'")).firstMatch.waitForExistence(timeout: 5))
        keep(app, "guide-tailscale")
        tap(app.buttons["取消"])
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertEqual(row.label, "Tailscale")
        tap(row)
        tap(app.buttons["登录"])
        let safari = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        XCTAssertTrue(safari.wait(for: .runningForeground, timeout: 10))
        app.activate()
        XCTAssertTrue(app.buttons["进入首页"].waitForExistence(timeout: 15))
        XCTAssertTrue(row.wait(for: \.label, toEqual: "Tailscale、运行中", timeout: 5), row.label)
        keep(app, "guide-tailscale-done")
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    /// A camera reads the same address.
    @MainActor
    func testAScannedAddressIsRead() {
        let app = launch(vpn: "connects", "-camera", "url")
        defer { app.terminate() }
        tap(app.buttons["扫码"])
        tap(app.buttons["相机"])
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 8))
    }

    /// What cannot be downloaded stays to be put right, and going back finds what was typed.
    @MainActor
    func testGoingBackKeepsWhatWasTyped() {
        let app = launch()
        defer { app.terminate() }
        type(Self.address + "/fail", in: app)
        proceed(app)
        XCTAssertTrue(app.staticTexts["下载不到 · 检查网址和网络，再试一次"].waitForExistence(timeout: 8))
        XCTAssertEqual(field(app).value as? String, Self.address + "/fail")
        type(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 5), in: app)
        proceed(app)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 8))
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(app.staticTexts["从哪里开始？"].waitForExistence(timeout: 5))
        XCTAssertEqual(field(app).value as? String, Self.address)
    }

    /// Refusing the system's question stays on the step, and can be asked again.
    @MainActor
    func testARefusedVPNCanBeTriedAgain() {
        let app = launch(vpn: "refused")
        defer { app.terminate() }
        type(Self.address, in: app)
        proceed(app)
        tap(app.buttons["启动"])
        XCTAssertTrue(app.staticTexts["没有允许添加 VPN，请重试并选「允许」"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["连接网络"].exists)
        tap(app.buttons["重试"])
        XCTAssertTrue(app.staticTexts["没有允许添加 VPN，请重试并选「允许」"].waitForExistence(timeout: 8))
    }

    /// What went wrong is said in words with what to do; what the system called it is behind the ⓘ.
    /// Tried again it is seen to be tried.
    @MainActor
    func testAFailureSaysWhatToDo() {
        let app = launch(vpn: "fails")
        defer { app.terminate() }
        type(Self.address, in: app)
        proceed(app)
        tap(app.buttons["启动"])
        let why = app.staticTexts["VPN 没有响应，请重试。多次失败时请重启手机。"]
        XCTAssertTrue(why.waitForExistence(timeout: 8))
        XCTAssertFalse(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'IPC'")).firstMatch.exists)
        app.buttons["重试"].tap()
        XCTAssertTrue(app.staticTexts["正在启动…"].waitForExistence(timeout: 2))
        XCTAssertFalse(why.exists)
        XCTAssertTrue(why.waitForExistence(timeout: 8))
        tap(app.buttons["说明"].firstMatch)
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'IPC'")).firstMatch.waitForExistence(timeout: 5))
    }

    /// Another app, or 稍后再说, loses nothing; the home page leads back.
    @MainActor
    func testLeavingLosesNothing() {
        let app = launch()
        defer { app.terminate() }
        type(Self.address, in: app)
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(field(app).waitForExistence(timeout: 5))
        XCTAssertEqual(field(app).value as? String, Self.address)
        tap(app.buttons["稍后再说"])
        tap(app.buttons["继续设置"])
        XCTAssertTrue(field(app).waitForExistence(timeout: 5))
        XCTAssertEqual(field(app).value as? String, Self.address)
        proceed(app)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 8))
        tap(app.buttons["稍后再说"])
        tap(app.buttons["继续设置"])
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 5))
    }

    /// On its side the button at the foot still shows, and works.
    @MainActor
    func testTheButtonsShowOnItsSide() {
        let app = launch()
        defer {
            XCUIDevice.shared.orientation = .portrait
            app.terminate()
        }
        type(Self.address, in: app)
        XCUIDevice.shared.orientation = .landscapeLeft
        proceed(app)
        tap(app.buttons["启动"])
        XCTAssertTrue(app.buttons["进入首页"].wait(for: \.isHittable, toEqual: true, timeout: 8))
    }

    /// The kernel in the app reads a text itself; what is wrong stays under it.
    @MainActor
    func testAWrongConfigurationSaysWhy() {
        let app = launch()
        defer { app.terminate() }
        type("{\"final\":\"nowhere\"}", in: app)
        proceed(app)
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS '指向的名字不存在'")).firstMatch.waitForExistence(timeout: 6))
        XCTAssertEqual(field(app).value as? String, "{\"final\":\"nowhere\"}")
        XCTAssertFalse(app.staticTexts["连接网络"].exists)
    }
}
#endif
