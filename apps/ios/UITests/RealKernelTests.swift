#if targetEnvironment(simulator)
import XCTest

/// The app on real kernels instead of the sample: the one it carries while nothing runs, and one
/// that runs outside the Simulator. Only `scripts/real-kernel.sh` has what they need.
final class RealKernelTests: XCTestCase {
    private var address = ""

    override func setUpWithError() throws {
        continueAfterFailure = false
        address = try given("RIVULET_PROFILE")
        // The guide shows on a device that has no configuration.
        try around("/phone/forget")
    }

    private func given(_ name: String) throws -> String {
        guard let value = ProcessInfo.processInfo.environment[name] else { throw XCTSkip("run by scripts/real-kernel.sh") }
        return value
    }

    @MainActor
    private func tap(_ element: XCUIElement) {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 10), "\(element)")
        element.tap()
    }

    @MainActor
    private func text(_ app: XCUIApplication, _ part: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", part)).firstMatch
    }

    @MainActor
    private func shows(_ app: XCUIApplication, _ part: String) {
        XCTAssertTrue(text(app, part).waitForExistence(timeout: 10), part)
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    @MainActor
    private func typeAddress(in app: XCUIApplication) {
        let field = app.descendants(matching: .any)["first-profile-input"].firstMatch
        tap(field)
        field.typeText(address)
        let proceed = app.buttons["继续"]
        if proceed.wait(for: \.isHittable, toEqual: true, timeout: 3) { proceed.tap() }
    }

    /// On the page of a configuration that follows its provider: until when it is paid for, then
    /// made custom and handed back.
    @MainActor
    private func customizeAndHandBack(_ app: XCUIApplication, _ name: String) {
        // The way back is called 更多 too.
        let menu = app.navigationBars.buttons.matching(NSPredicate(format: "label == '更多' AND identifier != 'BackButton'")).firstMatch
        // The test subscription has used 6 GB of its 100 GB allowance.
        shows(app, "剩余 94.0 GB")
        shows(app, "到期")
        keep(app, "\(name)-follows")
        tap(menu)
        tap(app.buttons["改成自定义…"])
        tap(app.alerts.buttons["改"])
        shows(app, "自定义 · 使用中")
        keep(app, "\(name)-custom")
        tap(menu)
        tap(app.buttons["改回跟随机场…"])
        tap(app.alerts.buttons["改回"])
        shows(app, "订阅 · 使用中")
        shows(app, "到期")
        keep(app, "\(name)-follows-again")
    }

    /// From the connection on show: said once it is so, and taken back there.
    @MainActor
    private func sendElsewhere(_ app: XCUIApplication) {
        tap(app.navigationBars.buttons["连接操作"])
        tap(app.buttons["更改走向…"])
        tap(app.navigationBars.buttons["更改"])
        shows(app, "127.0.0.1 改走 Proxy，1 小时后换回")
        keep(app, "sent-elsewhere")
        tap(app.buttons["撤销"])
    }

    /// From the rules: the provider's are all there again when the one of the change is taken back.
    @MainActor
    private func changeForAWhile(_ app: XCUIApplication) {
        XCTAssertTrue(app.buttons["规则 1"].waitForExistence(timeout: 10))
        tap(app.buttons["改走…"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '走向'")).firstMatch)
        tap(app.buttons["拦截"])
        tap(app.buttons["有效期"])
        tap(app.buttons["临时应用 1 小时"])
        XCTAssertTrue(app.navigationBars["更改走向"].waitForNonExistence(timeout: 5))
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(app.buttons["规则 2"].waitForExistence(timeout: 5))
        // Where it goes now is what was just made of it.
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label == '拦截'")).firstMatch.waitForExistence(timeout: 5))
        keep(app, "changed-for-a-while")
        XCTAssertTrue(app.buttons["撤销"].waitForNonExistence(timeout: 12))
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label CONTAINS 'www.example.com' AND label CONTAINS '到期'")).firstMatch)
        app.swipeUp()
        tap(app.buttons["撤销这条临时规则"])
        XCTAssertTrue(app.buttons["规则 1"].waitForExistence(timeout: 5))
        keep(app, "taken-back")
    }

    /// The guide on the kernel the app carries. The Simulator cannot add a VPN, and the guide says so;
    /// the configuration is there all the same.
    @MainActor
    func testTheGuideWithoutARunningKernel() {
        let app = XCUIApplication()
        app.launch()
        defer { app.terminate() }
        XCTAssertTrue(app.staticTexts["从哪里开始？"].waitForExistence(timeout: 10))
        typeAddress(in: app)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 10))
        shows(app, "条规则")
        keep(app, "guide-read")
        tap(app.buttons["启动"])
        XCTAssertTrue(app.buttons["重试"].waitForExistence(timeout: 20))
        keep(app, "guide-refused")
        tap(app.buttons["稍后再说"])
        tap(app.tabBars.buttons["更多"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '配置'")).firstMatch)
        customizeAndHandBack(app, "stopped")
        chooseWhileStopped(app)
    }

    /// A node chosen before the VPN was ever on is still the one after the app is opened again.
    @MainActor
    private func chooseWhileStopped(_ app: XCUIApplication) {
        let backup = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Backup'")).firstMatch
        for again in [false, true] {
            if again { app.launch() }
            tap(app.tabBars.buttons["节点"])
            tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Proxy'")).firstMatch)
            XCTAssertTrue(backup.waitForExistence(timeout: 10))
            XCTAssertEqual(backup.isSelected, again)
            if !again { tap(backup) }
            XCTAssertTrue(backup.wait(for: \.isSelected, toEqual: true, timeout: 5))
        }
        keep(app, "chosen-while-stopped")
    }

    /// The same configuration imported into a kernel that runs, its connections and its log.
    @MainActor
    func testARunningKernel() throws {
        let app = XCUIApplication()
        let kernel = try ["-kernel", given("RIVULET_SOCKET")]
        app.launchArguments = kernel + ["-tab", "config"]
        app.launch()
        tap(app.navigationBars.buttons["添加配置"])
        tap(app.buttons["导入…"])
        typeAddress(in: app)
        shows(app, "条规则")
        tap(app.buttons["导入"].firstMatch)
        shows(app, "订阅 · 使用中")
        customizeAndHandBack(app, "running")
        app.terminate()

        app.launchArguments = kernel + ["-tab", "insight", "-insightMode", "links"]
        app.launch()
        let row = app.buttons.matching(NSPredicate(format: "identifier == 'connection-row' AND label CONTAINS '127.0.0.1'")).firstMatch
        tap(row)
        XCTAssertTrue(app.navigationBars.buttons["连接操作"].waitForExistence(timeout: 10))
        keep(app, "connection")
        sendElsewhere(app)
        app.terminate()

        app.launchArguments = kernel + ["-tab", "rules", "-ruleQuery", "www.example.com"]
        app.launch()
        changeForAWhile(app)
        app.terminate()

        app.launchArguments = kernel + ["-tab", "logs"]
        app.launch()
        shows(app, "切到配置 示例机场")
        keep(app, "logs")
        tap(app.buttons["原文"])
        shows(app, "current configuration profile: 示例机场")
        keep(app, "logs-raw")
        app.terminate()
    }

    /// Asks what `scripts/real_kernel.py` runs around the app; returns its answer.
    @discardableResult
    private func around(_ path: String) throws -> String {
        try String(contentsOf: XCTUnwrap(URL(string: path, relativeTo: URL(string: address))), encoding: .utf8)
    }

    /// The first use to its end and what comes after it, with a kernel on the app's own files where
    /// the phone has its VPN.
    @MainActor
    func testFromTheFirstUseOn() throws {
        let app = XCUIApplication()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-vpn", "connects"]
        app.launch()
        defer {
            app.terminate()
            _ = try? around("/phone/stop")
        }
        typeAddress(in: app)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 10))
        try around("/phone/start")
        tap(app.buttons["启动"])
        XCTAssertTrue(app.staticTexts["已连接"].waitForExistence(timeout: 20))
        shows(app, "Relay")
        keep(app, "guide-connected")
        tap(app.buttons["进入首页"])
        XCTAssertTrue(app.navigationBars.buttons["停止"].waitForExistence(timeout: 10))
        XCTAssertEqual(try around("/phone/through"), "Relay")

        // Chosen while nothing runs, it is what the next start uses.
        app.terminate()
        try around("/phone/stop")
        app.launch()
        let backup = member("Backup", app)
        openGroup("Proxy", app)
        XCTAssertTrue(backup.waitForExistence(timeout: 10))
        XCTAssertFalse(backup.isSelected)
        tap(backup)
        XCTAssertTrue(backup.wait(for: \.isSelected, toEqual: true, timeout: 5))
        try around("/phone/start")
        tap(app.tabBars.buttons["首页"])
        tap(app.navigationBars.buttons["启动"])
        XCTAssertTrue(app.navigationBars.buttons["停止"].waitForExistence(timeout: 20))
        XCTAssertEqual(try around("/phone/through"), "Backup")
        keep(app, "started-on-the-chosen")

        // Among what the provider sent, a tap uses the node as well.
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE")]
        app.launch()
        openGroup("示例机场", app)
        let relay = member("Relay", app)
        tap(relay)
        XCTAssertTrue(relay.wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertEqual(try around("/phone/through"), "Relay")
        keep(app, "used-from-the-provider")
        try addNodes(app)
        try importAnother(app)
        try useFromASource(app)
        try slow(app)
        try takeBackFromTheLastHour(app)
        try keepForGood(app)
        try seeInInsight(app)
        try testASite(app)
    }

    /// Tailscale from the guide and after it: turned back it leaves nothing, also when the app ended
    /// in between; its login, once through, closes the page.
    @MainActor
    func testTailscaleIsThereOnceLoggedIn() throws {
        _ = try given("RIVULET_HEADSCALE")
        let app = XCUIApplication()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-vpn", "connects"]
        app.launch()
        defer {
            app.terminate()
            _ = try? around("/phone/stop")
        }
        typeAddress(in: app)
        XCTAssertTrue(app.staticTexts["连接网络"].waitForExistence(timeout: 10))
        try around("/phone/start")
        tap(app.buttons["启动"])
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tailscale'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 20))
        XCTAssertTrue(row.wait(for: \.isEnabled, toEqual: true, timeout: 10))
        tap(row)
        tap(app.buttons["登录"])
        try tailscale("ts starting")
        keep(app, "tailscale-asks")
        tap(app.buttons["取消"])
        try tailscale("")
        keep(app, "tailscale-turned-back")

        tap(row)
        tap(app.buttons["登录"])
        try tailscale("ts starting")
        try around("/phone/control")
        try tailscale("ts needs_login")
        let safari = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        XCTAssertTrue(safari.wait(for: .runningForeground, timeout: 20))
        keep(safari, "tailscale-login-page")
        try around("/phone/log-in")
        try tailscale("ts running")
        app.activate()
        XCTAssertTrue(row.wait(for: \.label, toEqual: "Tailscale、运行中", timeout: 15), row.label)
        keep(app, "tailscale-logged-in")
        tap(app.buttons["进入首页"])

        // Another one, and the app ends before its login.
        tap(app.tabBars.buttons["更多"])
        tap(app.buttons["添加 Tailscale 或 WireGuard"])
        tap(app.buttons["Tailscale…"])
        tap(app.buttons["登录"])
        try tailscale("ts running,ts-2 starting")
        app.terminate()
        try around("/phone/control")
        try tailscale("ts running,ts-2 needs_login")
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "more"]
        app.launch()
        try tailscale("ts running")
        XCTAssertTrue(app.buttons["添加 Tailscale 或 WireGuard"].waitForExistence(timeout: 10))
        keep(app, "tailscale-ended-in-between")
    }

    /// The kernel's Tailscale endpoints come to these states.
    private func tailscale(_ expected: String) throws {
        var now = ""
        for _ in 0..<40 {
            now = try around("/phone/tailscale")
            if now == expected { return }
            Thread.sleep(forTimeInterval: 0.5)
        }
        XCTFail("\(now) instead of \(expected)")
    }

    @MainActor
    private func member(_ name: String, _ app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name + "，")).firstMatch
    }

    @MainActor
    private func openGroup(_ name: String, _ app: XCUIApplication) {
        tap(app.tabBars.buttons["节点"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch)
    }

    /// Others' nodes go into the configuration in use, whose provider is asked about first.
    @MainActor
    private func addNodes(_ app: XCUIApplication) throws {
        tap(app.navigationBars.buttons.firstMatch)
        tap(app.buttons["添加"])
        tap(app.buttons["添加订阅"])
        XCTAssertTrue(app.navigationBars["把节点加进「示例机场」"].waitForExistence(timeout: 5))
        type("/more", in: app)
        tap(app.buttons["添加节点"])
        tap(app.alerts.buttons["改"])
        shows(app, "已把 2 个节点加进「示例机场」")
        keep(app, "nodes-added")
    }

    @MainActor
    private func type(_ path: String, in app: XCUIApplication) {
        let field = app.descendants(matching: .any)["first-profile-input"].firstMatch
        tap(field)
        field.typeText("http://127.0.0.1:17880" + path)
        let proceed = app.buttons["继续"]
        if proceed.wait(for: \.isHittable, toEqual: true, timeout: 3) { proceed.tap() }
    }

    /// Another configuration takes over, and one tap goes back.
    @MainActor
    private func importAnother(_ app: XCUIApplication) throws {
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "config"]
        app.launch()
        tap(app.navigationBars.buttons["添加配置"])
        tap(app.buttons["导入…"])
        type("/second.yaml", in: app)
        shows(app, "条规则")
        tap(app.buttons.matching(NSPredicate(format: "label == '导入' AND identifier != 'BackButton'")).firstMatch)
        let back = app.buttons["换回「示例机场」"]
        XCTAssertTrue(back.waitForExistence(timeout: 10))
        keep(app, "imported-another")
        tap(back)
        XCTAssertTrue(back.waitForNonExistence(timeout: 5))
        shows(app, "没在使用")
        keep(app, "gone-back")
    }

    /// A slow answer says in which part the time went, and its site can be tested from there.
    @MainActor
    private func slow(_ app: XCUIApplication) throws {
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "insight", "-insightMode", "links"]
        app.launch()
        try around("/phone/slow")
        let row = app.buttons.matching(NSPredicate(format: "identifier == 'connection-row' AND label CONTAINS '127.0.0.1'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 20))
        tap(row)
        shows(app, "慢在 127.0.0.1 处理")
        keep(app, "slow-connection")
    }

    /// A change for an hour is one row of the last hour, which takes it back.
    @MainActor
    private func takeBackFromTheLastHour(_ app: XCUIApplication) throws {
        try sendSlowElsewhere(app)
        XCTAssertEqual(try around("/phone/overlays"), "1")
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "home"]
        app.launch()
        tap(app.buttons.matching(NSPredicate(format: "label == '设备活动' OR label ENDSWITH '条提醒'")).firstMatch)
        let undo = app.buttons.matching(NSPredicate(format: "label == '撤销'"))
        XCTAssertTrue(undo.firstMatch.waitForExistence(timeout: 10))
        XCTAssertEqual(undo.count, 1)
        keep(app, "last-hour")
        tap(undo.firstMatch)
        XCTAssertTrue(undo.firstMatch.waitForNonExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 2)
        keep(app, "last-hour-taken-back")
        XCTAssertEqual(try around("/phone/overlays"), "0")
    }

    @MainActor
    private func sendSlowElsewhere(_ app: XCUIApplication) throws {
        tap(app.navigationBars.buttons["连接操作"])
        tap(app.buttons["更改走向…"])
        tap(app.navigationBars.buttons["更改"])
        shows(app, "127.0.0.1 改走 Proxy，1 小时后换回")
    }

    /// For good, it is a rule of the configuration, and the one for an hour ends with that.
    @MainActor
    private func keepForGood(_ app: XCUIApplication) throws {
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "insight", "-insightMode", "links"]
        app.launch()
        tap(app.buttons.matching(NSPredicate(format: "identifier == 'connection-row' AND label CONTAINS '127.0.0.1'")).firstMatch)
        try sendSlowElsewhere(app)
        XCTAssertEqual(try around("/phone/overlays"), "1")
        XCTAssertTrue(app.buttons["撤销"].waitForNonExistence(timeout: 15))
        tap(app.navigationBars.buttons["连接操作"])
        tap(app.buttons["更改走向…"])
        tap(app.buttons.matching(NSPredicate(format: "label CONTAINS '1 小时'")).firstMatch)
        tap(app.buttons["一直这样"])
        keep(app, "for-good-sheet")
        tap(app.navigationBars.buttons["更改"])
        shows(app, "以后 127.0.0.1 都走 Proxy")
        keep(app, "for-good")
        XCTAssertFalse(app.buttons["撤销"].exists)
        XCTAssertEqual(try around("/phone/overlays"), "0")
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "rules"]
        app.launch()
        shows(app, "规则 2")
        keep(app, "for-good-rules")
    }

    /// Among the nodes of a source as well, a tap uses the node.
    @MainActor
    private func useFromASource(_ app: XCUIApplication) throws {
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "nodes"]
        app.launch()
        openGroup("127.0.0.1", app)
        // It answers where Backup does.
        let more = member("127.0.0.1/More 2", app)
        tap(more)
        XCTAssertTrue(more.wait(for: \.isSelected, toEqual: true, timeout: 5))
        XCTAssertEqual(try around("/phone/through"), "Backup")
        keep(app, "used-from-a-source")
    }

    /// From the home page to a site, over the insight tab as it was left.
    @MainActor
    private func seeInInsight(_ app: XCUIApplication) throws {
        for _ in 0..<6 { try around("/phone/through") }
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-insightMode", "links"]
        app.launch()
        tap(app.tabBars.buttons["洞察"])
        XCTAssertTrue(app.buttons.matching(identifier: "connection-row").firstMatch.waitForExistence(timeout: 10))
        tap(app.tabBars.buttons["首页"])
        let site = app.buttons.matching(NSPredicate(format: "label CONTAINS 'through.example'")).firstMatch
        for _ in 0..<5 where !(site.exists && site.isHittable) { app.swipeUp() }
        keep(app, "home-sites")
        tap(site)
        tap(app.buttons["在洞察中查看"])
        XCTAssertTrue(app.navigationBars["网站"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["through.example"].waitForExistence(timeout: 5))
        keep(app, "site-in-insight")
    }

    /// What no connection went to can be tested from the search.
    @MainActor
    private func testASite(_ app: XCUIApplication) throws {
        app.terminate()
        app.launchArguments = try ["-kernel", given("RIVULET_PHONE"), "-tab", "insight", "-insightMode", "links"]
        app.launch()
        tap(app.navigationBars.buttons["搜索"])
        let field = app.searchFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText("nowhere.example")
        tap(app.buttons["测一下 nowhere.example"])
        shows(app, "nowhere.example")
        keep(app, "tested")
    }
}
#endif
