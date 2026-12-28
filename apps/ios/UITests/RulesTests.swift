#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample kernel. No VPN profile, entitlement or external service.
final class RulesTests: XCTestCase {
    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        if XCUIDevice.shared.orientation.isLandscape { XCUIDevice.shared.orientation = .portrait }
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-tab", "rules"] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func tap(_ element: XCUIElement, _ message: String = "") {
        XCTAssertTrue(element.exists && element.isHittable || element.wait(for: \.isHittable, toEqual: true, timeout: 8), message)
        element.tap()
    }

    /// A lookup says where the destination goes and why, and starts an exception for it.
    @MainActor
    func testALookupStartsAnExceptionForItsHost() {
        let app = launch("-ruleQuery", "www.netflix.com")
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["改走…"].waitForExistence(timeout: 8))
        keep("lookup", app)
        tap(app.buttons["判定过程"])
        XCTAssertTrue(app.navigationBars["判定过程"].waitForExistence(timeout: 5))
        tap(app.buttons["完成"])
        tap(app.buttons["改走…"])
        XCTAssertTrue(app.navigationBars["更改走向"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["有效期"].exists)
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(app.navigationBars["更改走向"].waitForNonExistence(timeout: 5))
    }

    /// A rule by address stops the lookup of a name, until its button has the name resolved.
    @MainActor
    func testALookupResolvesWhenAsked() {
        let app = launch("-rules", "notes", "-ruleQuery", "www.netflix.com")
        defer { app.terminate() }
        let resolve = app.buttons["解析"]
        XCTAssertTrue(app.staticTexts["待解析域名"].waitForExistence(timeout: 10))
        keep("lookup-pending", app)
        tap(resolve)
        XCTAssertTrue(app.buttons["定位到默认"].waitForExistence(timeout: 5))
        XCTAssertFalse(resolve.exists || app.staticTexts["待解析域名"].exists)
        keep("lookup-resolved", app)
    }

    /// A host sent elsewhere for a while: said at once, at its effective position, and taken back.
    @MainActor
    func testAnExceptionIsSaidAndTakenBack() {
        let app = launch("-ruleQuery", "www.netflix.com")
        defer { app.terminate() }
        reject(in: app)
        XCTAssertTrue(app.staticTexts["新增规则「域名 www.netflix.com」 · 1 小时"].exists)
        // The answer to what was looked up is the new rule's.
        let goes = app.staticTexts.matching(NSPredicate(format: "label == '拦截'")).firstMatch
        XCTAssertTrue(goes.waitForExistence(timeout: 5))
        tap(app.buttons["撤销"])
        XCTAssertTrue(app.buttons["规则 10"].waitForExistence(timeout: 5))
        reject(in: app)
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(app.buttons["规则 11"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["撤销"].waitForNonExistence(timeout: 12))
        app.swipeUp()
        tap(app.collectionViews.buttons.matching(NSPredicate(format: "label CONTAINS 'www.netflix.com' AND label CONTAINS '到期'")).firstMatch)
        app.swipeUp()
        tap(app.buttons["撤销这条临时规则"])
        XCTAssertTrue(app.buttons["规则 10"].waitForExistence(timeout: 5))
    }

    @MainActor
    private func reject(in app: XCUIApplication) {
        tap(app.buttons["改走…"])
        tap(button("走向", in: app))
        let apply = app.buttons["有效期"]
        tap(app.buttons["拦截"])
        XCTAssertTrue(apply.wait(for: \.isEnabled, toEqual: true, timeout: 5))
        tap(apply)
        tap(app.buttons["临时应用 1 小时"])
        XCTAssertTrue(app.navigationBars["更改走向"].waitForNonExistence(timeout: 5))
    }

    @MainActor
    private func button(_ title: String, in app: XCUIElement) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", title)).firstMatch
    }

    @MainActor
    private func keep(_ name: String, _ app: XCUIApplication) {
        let shot = XCTAttachment(screenshot: app.frame.width > app.frame.height ? XCUIScreen.main.screenshot() : app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    @MainActor
    func testOpeningAndClosingIsReadOnly() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        let row = button("规则 4、", in: app)
        tap(row)
        XCTAssertTrue(app.navigationBars["公司网站"].waitForExistence(timeout: 8))
        XCTAssertFalse(app.buttons["保存"].exists)
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(row.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertFalse(app.buttons["撤销"].exists)
    }

    @MainActor
    func testDisablingAndDeletingCanBothBeUndone() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        let row = button("规则 4、公司网站", in: app)
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        tap(row)
        tap(app.buttons["更多设置"])
        let off = app.switches["停用"].firstMatch
        XCTAssertTrue(off.waitForExistence(timeout: 5))
        off.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        tap(app.buttons["保存"])
        tap(app.buttons["撤销"])
        XCTAssertTrue(app.staticTexts["已撤销"].waitForExistence(timeout: 5))
        XCTAssertEqual(off.value as? String, "0")
        tap(app.navigationBars.buttons.firstMatch)
        row.swipeLeft()
        tap(app.buttons["删除"])
        tap(app.buttons["从配置文件删除"])
        XCTAssertTrue(row.waitForNonExistence(timeout: 5))
        tap(app.buttons["撤销"])
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["国内直连"].exists)
    }

    @MainActor
    func testAChangedRuleAsksBeforeItIsLeft() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        tap(button("规则 4", in: app))
        let bar = app.navigationBars["公司网站"]
        XCTAssertTrue(bar.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["保存"].exists)
        keep("detail", app)
        tap(button("走向", in: app))
        tap(app.buttons["拦截"])
        XCTAssertTrue(app.buttons["保存"].waitForExistence(timeout: 5))
        keep("changed", app)
        tap(bar.buttons.firstMatch)
        XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 5))
        keep("leave", app)
        tap(app.buttons["继续编辑"])
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.01, dy: 0.55)).press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.55)))
        tap(app.buttons["继续编辑"])
        tap(app.tabBars.buttons["节点"])
        tap(app.buttons["继续编辑"])
        tap(app.buttons["不保存"])
        XCTAssertTrue(app.buttons["保存"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(bar.exists)
        tap(bar.buttons.firstMatch)
        XCTAssertTrue(bar.waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testSavingAndTakingBackAComment() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        tap(button("规则 4", in: app))
        let note = app.descendants(matching: .any)["rule-comment"].firstMatch
        tap(note)
        let next = button("添加条件", in: app)
        let before = next.frame.minY
        note.typeText("Office\nVPN")
        XCTAssertTrue(app.buttons["保存"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        keep("edit-single", app)
        XCTAssertGreaterThan(next.frame.minY, before + 8)
        XCTAssertLessThanOrEqual(app.buttons["保存"].frame.maxY, app.keyboards.firstMatch.frame.minY)
        tap(app.buttons["保存"])
        tap(app.buttons["撤销"])
        XCTAssertTrue(app.staticTexts["已撤销"].waitForExistence(timeout: 5))
        XCTAssertFalse((note.value as? String ?? "").contains("Office"))
    }

    @MainActor
    func testEditingABlockNeedsALongPress() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        let title = app.staticTexts["国内直连"]
        XCTAssertTrue(title.waitForExistence(timeout: 12))
        title.tap()
        XCTAssertFalse(app.navigationBars["改注释"].exists)
        title.press(forDuration: 0.8)
        tap(app.buttons["改注释"])
        let note = app.descendants(matching: .any)["block-comment"].firstMatch
        tap(note)
        note.typeText(" LAN")
        keep("edit-note", app)
        tap(app.buttons["保存"])
        tap(app.buttons["撤销"])
        XCTAssertTrue(title.waitForExistence(timeout: 8))
    }

    @MainActor
    func testFollowingStillOffersATemporaryRule() {
        let app = launch("-follow", "current", "-rules", "usual")
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["添加规则"].waitForExistence(timeout: 8))
        keep("follow-list", app)
        tap(app.buttons["添加规则"])
        tap(app.segmentedControls.buttons["协议"])
        tap(app.buttons["rule-protocol"])
        tap(app.buttons["QUIC"])
        tap(button("走向", in: app))
        tap(app.buttons["拦截"])
        XCTAssertFalse(app.buttons["保存"].exists)
        keep("follow", app)
        tap(app.buttons["临时 1 小时"])
        tap(app.buttons["撤销"])
    }

    /// The tops of the rules on the page, by their numbers. After a scroll the next count of hits
    /// has List measure its rows again: it moves the offset and the rows in two steps, both before
    /// anything is drawn. A query of one element can fall between them and find a row without a
    /// frame; a snapshot of the list has it finish first.
    @MainActor
    private func places(in list: XCUIElement) throws -> [String: CGFloat] {
        var tops: [String: CGFloat] = [:]
        func walk(_ element: any XCUIElementSnapshot) {
            if element.elementType == .button, element.label.hasPrefix("规则 "), let number = element.label.split(separator: "、").first {
                tops[String(number)] = element.frame.minY
            }
            element.children.forEach(walk)
        }
        walk(try list.snapshot())
        return tops
    }

    @MainActor
    func testScrollingAndReturningToTheSameRule() throws {
        // The large sample adds a temporary rule among the ones in the file.
        let app = launch("-rules", "usual", "-ruleCount", "299")
        defer { app.terminate() }
        let list = app.collectionViews.firstMatch
        XCTAssertTrue(list.waitForExistence(timeout: 10))
        for _ in 0..<4 { list.swipeUp() }
        XCTAssertTrue(app.segmentedControls.buttons["规则 300"].exists)
        // By number: a row's hits change, and List gives its rules other cells.
        let middle = app.frame.height * 0.45 ..< app.frame.height * 0.75
        let (number, position) = try XCTUnwrap(places(in: list).first { middle.contains($0.value) })
        let original = button(number + "、", in: app)
        original.tap()
        tap(app.navigationBars.buttons.firstMatch)
        XCTAssertTrue(original.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertEqual(try XCTUnwrap(places(in: list)[number]), position, accuracy: 5)
        keep("long-list", app)
    }

    @MainActor
    func testAddingBySiteAppSetAndPort() {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        tap(app.buttons["添加规则"])
        let kinds = app.segmentedControls.buttons
        XCTAssertTrue(kinds["应用"].waitForExistence(timeout: 8))
        keep("add-site", app)
        tap(kinds["应用"])
        XCTAssertTrue(app.staticTexts["最近连接"].waitForExistence(timeout: 5))
        keep("add-app", app)
        tap(kinds["规则集"])
        tap(app.buttons["rule-set"])
        tap(app.buttons["cn"])
        keep("add-set", app)
        tap(kinds["协议"])
        tap(app.buttons["rule-protocol"])
        keep("protocol-menu", app)
        tap(button("SSH", in: app))
        XCTAssertTrue(button("协议", in: app.collectionViews.firstMatch).exists)
        keep("add-protocol", app)
        tap(button("走向", in: app))
        tap(app.buttons["拦截"])
        tap(app.buttons["添加"])
        XCTAssertTrue(app.navigationBars["端口 22"].waitForExistence(timeout: 8))
        tap(app.buttons["撤销"])
    }

    @MainActor
    func testLandscapeKeepsTheTypingLineClearOfSaveActions() {
        let app = launch("-rules", "usual", "-editRule", "4")
        defer { XCUIDevice.shared.orientation = .portrait; app.terminate() }
        XCTAssertTrue(app.navigationBars["公司网站"].waitForExistence(timeout: 12))
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.navigationBars["公司网站"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        let note = app.descendants(matching: .any)["rule-comment"].firstMatch
        tap(note)
        note.typeText("Office\nVPN")
        let save = app.buttons["保存"]
        XCTAssertTrue(save.wait(for: \.isHittable, toEqual: true, timeout: 5))
        keep("typing-landscape", app)
        let keyboard = app.keyboards.firstMatch.frame
        // Accessibility reports only the visible part of the field and omits the suggestion bar.
        XCTAssertGreaterThanOrEqual(note.frame.height, 38)
        XCTAssertLessThanOrEqual(note.frame.maxY + 8, keyboard.minY)
        XCTAssertGreaterThan(note.frame.maxY, app.navigationBars.firstMatch.frame.maxY + 16)
        for action in [save, app.buttons["不保存"]] {
            XCTAssertTrue(action.isHittable)
            XCTAssertLessThanOrEqual(action.frame.maxY, note.frame.minY)
        }
    }

    @MainActor
    func testLandscapeAndRestoringTheOriginalRoute() {
        let app = launch("-rules", "usual", "-editRule", "4")
        defer { XCUIDevice.shared.orientation = .portrait; app.terminate() }
        XCTAssertTrue(app.navigationBars["公司网站"].waitForExistence(timeout: 12))
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.navigationBars["公司网站"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        keep("landscape", app)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.35, dy: 0.7))
            .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.35, dy: 0.20)),
                   withVelocity: .slow, thenHoldForDuration: 0.3)
        let route = button("走向", in: app)
        tap(route)
        tap(app.buttons["拦截"])
        XCTAssertTrue(app.buttons["保存"].waitForExistence(timeout: 5))
        tap(route)
        tap(app.buttons["直连"])
        XCTAssertTrue(app.buttons["保存"].waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testReorderingKeepsTheHeadingAndCanBeUndone() throws {
        let app = launch("-rules", "usual")
        defer { app.terminate() }
        let source = button("规则 2", in: app)
        XCTAssertTrue(source.wait(for: \.isHittable, toEqual: true, timeout: 10))
        let sourceLabel = source.label
        let target = button("规则 3", in: app)
        source.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.6, thenDragTo: target.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8)),
                   withVelocity: .slow, thenHoldForDuration: 0.2)
        let undo = app.buttons["撤销"]
        XCTAssertTrue(undo.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["国内直连"].exists)
        XCTAssertFalse(button("规则 2", in: app).label.contains("ICMP"))
        keep("dragged", app)
        // A row can show the correct text but still carry its old card corners.
        let first = app.cells.containing(NSPredicate(format: "label BEGINSWITH %@", "规则 1、")).firstMatch
        let moved = app.cells.containing(NSPredicate(format: "label CONTAINS %@", "、ICMP、")).firstMatch
        try checkBottom(of: first, rounded: true, in: app)
        try checkBottom(of: moved, rounded: false, in: app)
        undo.tap()
        XCTAssertTrue(button("规则 2", in: app).wait(for: \.label, toEqual: sourceLabel, timeout: 5))
    }

    /// Three points above a lower corner, compare the inset edge with the page
    /// and the inside of the card on the same scanline, in either appearance.
    @MainActor
    private func checkBottom(of cell: XCUIElement, rounded: Bool, in app: XCUIApplication) throws {
        let row = cell.frame
        let image = try XCTUnwrap(app.screenshot().image.cgImage)
        let scale = CGFloat(image.width) / app.frame.width
        func color(_ x: CGFloat, pixelsUp: CGFloat) throws -> Int {
            var pixel = [UInt8](repeating: 0, count: 4)
            let context = try XCTUnwrap(CGContext(data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                                  space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
            let bottom = (row.maxY * scale).rounded() - CGFloat(image.height)
            context.draw(image, in: CGRect(x: -x * scale, y: bottom - pixelsUp, width: CGFloat(image.width), height: CGFloat(image.height)))
            return pixel.prefix(3).reduce(0) { $0 + Int($1) }
        }
        let page = try color(5, pixelsUp: 3 * scale)
        let edge = try color(row.minX + 4, pixelsUp: 3 * scale)
        let inside = try color(row.minX + 26, pixelsUp: 3 * scale)
        XCTAssertGreaterThan(abs(inside - page), 6)
        XCTAssertEqual(abs(edge - page) < abs(edge - inside), rounded, "Row \(row), colors \(page), \(edge), \(inside)")
        // The separator belongs to the middle row only. Check the last point at its centre.
        let middle = try color(row.midX, pixelsUp: 3 * scale)
        let divider = try (0..<Int(scale)).contains { abs(try color(row.midX, pixelsUp: CGFloat($0)) - middle) > 30 }
        XCTAssertEqual(divider, !rounded, "Divider at \(row)")
    }

    /// A rule on the network: its kinds are chosen, the current Wi-Fi's name filled in.
    @MainActor
    func testANewRuleTakesTheCurrentWifi() {
        let app = launch("-newRule", "network_type=wifi;wifi_ssid")
        defer { app.terminate() }
        XCTAssertTrue(app.navigationBars["添加规则"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["添加"].isEnabled)
        tap(app.buttons["Wi-Fi"])
        tap(app.buttons["蜂窝"])
        app.navigationBars["添加规则"].tap()
        XCTAssertTrue(app.buttons["Wi-Fi、蜂窝"].waitForExistence(timeout: 5))
        tap(app.buttons["用当前 Wi-Fi"])
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "value == 'home-5g'")).firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["用当前 Wi-Fi"].exists)
        XCTAssertFalse(app.staticTexts["当前判断不了"].exists)
        XCTAssertTrue(app.buttons["添加"].wait(for: \.isEnabled, toEqual: true, timeout: 5))
    }

    /// Without the Wi-Fi's name a rule can still name one, and says it cannot be judged.
    @MainActor
    func testAWithheldWifiNameLeavesTheConditionUndecided() {
        let app = launch("-wifiName", "", "-newRule", "network_type=wifi;wifi_ssid=home-5g")
        defer { app.terminate() }
        XCTAssertTrue(app.staticTexts["当前判断不了"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["用当前 Wi-Fi"].exists)
        XCTAssertTrue(app.buttons["添加"].wait(for: \.isEnabled, toEqual: true, timeout: 5))
    }

    @MainActor
    func testARuleSetOpensItsForm() {
        let app = launch("-rulesTab", "sets")
        defer { app.terminate() }
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'ads'")).firstMatch)
        XCTAssertTrue(app.navigationBars["ads"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["删除这个规则集…"].waitForExistence(timeout: 5))
        tap(app.navigationBars.buttons.firstMatch)
        tap(app.buttons["添加规则集"])
        XCTAssertTrue(app.navigationBars["添加规则集"].waitForExistence(timeout: 5))
    }

    /// The rule sets of a followed configuration are the Mac's: shown, and not to be typed in.
    @MainActor
    func testAFollowedRuleSetIsOnlyShown() {
        let app = launch("-follow", "current", "-rulesTab", "sets")
        defer { app.terminate() }
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'ads'")).firstMatch)
        XCTAssertTrue(app.navigationBars["ads"].waitForExistence(timeout: 5))
        let address = app.staticTexts["地址"]
        XCTAssertTrue(address.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["重试"].exists)
        XCTAssertFalse(app.buttons["删除这个规则集…"].exists)
        XCTAssertFalse(app.textFields.firstMatch.exists || app.secureTextFields.firstMatch.exists)
        // The whole row is one button to VoiceOver; the eye is at its end.
        app.buttons.matching(NSPredicate(format: "label ENDSWITH '显示'")).firstMatch
            .coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.5)).tap()
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'https://'")).firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        keep("followed-rule-set", app)
    }

    /// An address longer than its row, masked or shown, leaves the eye at the end of the row.
    @MainActor
    func testALongAddressKeepsItsEyeInTheRow() {
        let app = launch("-rulesTab", "sets", "-editRuleSet", "cn")
        defer { app.terminate() }
        func eye(_ action: String) -> XCUIElement {
            app.buttons.matching(NSPredicate(format: "label BEGINSWITH '地址' AND label ENDSWITH %@", action)).firstMatch
        }
        let show = eye("显示"), hide = eye("遮住")
        XCTAssertTrue(show.waitForExistence(timeout: 15))
        let masked = app.secureTextFields.firstMatch.frame, end = show.frame
        XCTAssertLessThanOrEqual(masked.maxX, end.minX)
        XCTAssertEqual(masked.midY, end.midY, accuracy: 4)
        tap(show)
        XCTAssertTrue(hide.waitForExistence(timeout: 5))
        let shown = app.textFields.matching(NSPredicate(format: "value BEGINSWITH 'https://'")).firstMatch.frame
        XCTAssertLessThanOrEqual(shown.maxX, hide.frame.minX)
        XCTAssertEqual(shown.midY, hide.frame.midY, accuracy: 4)
        XCTAssertEqual(hide.frame.maxX, end.maxX, accuracy: 2)
    }
}
#endif
