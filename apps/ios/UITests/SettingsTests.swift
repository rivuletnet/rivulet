#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample kernel. No VPN profile, entitlement or external service.
final class SettingsTests: XCTestCase {
    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES"] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func tap(_ element: XCUIElement, _ message: String = "") {
        XCTAssertTrue(element.wait(for: \.isHittable, toEqual: true, timeout: 8), message)
        element.tap()
    }

    @MainActor
    func testNotificationsHaveTheirOwnPage() {
        let app = launch("-tab", "settings")
        defer { app.terminate() }
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH '通知'")).firstMatch)
        XCTAssertTrue(app.navigationBars["通知"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.switches.firstMatch.exists)
    }

    @MainActor
    func testApplePushHasThreeChoices() {
        let app = launch("-tab", "settings", "-applePush", "system")
        defer { app.terminate() }
        let push = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Apple 推送'")).firstMatch
        for _ in 0..<4 where !push.isHittable { app.swipeUp() }
        tap(push)
        XCTAssertTrue(app.buttons["不接管"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["系统默认"].exists)
        tap(app.buttons["移动数据也接管"])
        XCTAssertTrue(push.wait(for: \.label, toEqual: "Apple 推送、移动数据也接管", timeout: 5), push.label)
        // The choice stays on the simulator; leave it at the default.
        tap(push)
        tap(app.buttons["系统默认"])
        XCTAssertTrue(push.wait(for: \.label, toEqual: "Apple 推送、系统默认", timeout: 5), push.label)
    }

    /// Without a login nothing is left behind, and the page opened again asks anew.
    @MainActor
    func testTailscaleIsAddedByItsLogin() {
        let app = launch("-tab", "more", "-endpoints", "none")
        defer { app.terminate() }
        let add = app.buttons["添加 Tailscale 或 WireGuard"]
        tap(add)
        tap(app.buttons["Tailscale…"])
        tap(app.buttons["登录"])
        let safari = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        XCTAssertTrue(safari.wait(for: .runningForeground, timeout: 10))
        app.activate()
        XCTAssertTrue(app.buttons["拷贝链接"].waitForExistence(timeout: 5))
        keep(app, "tailscale-waits")
        tap(app.buttons["取消"])
        XCTAssertTrue(add.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["拷贝链接"].waitForNonExistence(timeout: 5))
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tailscale'")).firstMatch.exists)
        tap(add)
        tap(app.buttons["Tailscale…"])
        XCTAssertTrue(app.buttons["登录"].waitForExistence(timeout: 5))
        keep(app, "tailscale-again")
    }

    /// Where the VPN does not start, the page says why and nothing was added.
    @MainActor
    func testTailscaleNeedsTheVPN() {
        let app = launch("-sampleStopped", "YES", "-vpn", "fails", "-tab", "more", "-endpoints", "none")
        defer { app.terminate() }
        let add = app.buttons["添加 Tailscale 或 WireGuard"]
        tap(add)
        tap(app.buttons["Tailscale…"])
        tap(app.buttons["启动 VPN 并登录"])
        XCTAssertTrue(app.buttons["启动 VPN 并登录"].waitForNonExistence(timeout: 3))
        XCTAssertTrue(app.buttons["启动 VPN 并登录"].waitForExistence(timeout: 8))
        keep(app, "tailscale-failed")
        tap(app.buttons["取消"])
        XCTAssertTrue(add.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Tailscale'")).firstMatch.exists)
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    /// Each endpoint says what it is, its name and how it is, in that order.
    @MainActor
    func testEndpointsSayWhatTheyAre() {
        let app = launch("-tab", "more", "-tailscale", "two", "-wireguard", "working")
        defer { app.terminate() }
        // The system joins them with a comma of either language.
        for words in ["Tailscale(, |、)ts(, |、).*台在线", "Tailscale(, |、)ts-2(, |、).*台在线", "WireGuard(, |、)wg(, |、).*个在线"] {
            let row = app.buttons.matching(NSPredicate(format: "label MATCHES %@", words)).firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 8), words)
        }
        keep(app, "more-two-tailscales")
    }

    /// Whose endpoint it is, in a followed configuration, its page says.
    @MainActor
    func testAFollowedEndpointSaysWhoseItIs() {
        let app = launch("-tab", "more", "-follow", "current")
        defer { app.terminate() }
        let row = app.buttons.matching(NSPredicate(format: "label MATCHES 'Tailscale(, |、)ts(, |、).*'")).firstMatch
        tap(row)
        XCTAssertTrue(app.navigationBars["ts"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["跟随 · 书房的 Mac"].waitForExistence(timeout: 5))
        keep(app, "endpoint-followed")
    }

    @MainActor
    func testAnEndpointsFormAsksBeforeRemovingIt() {
        let app = launch("-tab", "more", "-endpoint", "wg", "-endpointForm", "YES")
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["取消"].waitForExistence(timeout: 15))
        let remove = app.buttons["删除端点…"]
        for _ in 0..<5 where !(remove.exists && remove.isHittable) { app.swipeUp() }
        tap(remove)
        XCTAssertTrue(app.staticTexts["删除 WireGuard「wg」？"].waitForExistence(timeout: 5))
    }

    /// The gradient's color and strength change the page at once and are kept; off, it is one
    /// plain color. The slider catches at its stops, and their names go to them.
    @MainActor
    func testTheGradientFollowsItsControls() throws {
        let app = launch("-tab", "settings")
        defer { app.terminate() }
        /// The colors of the screen at these places, in parts of its size.
        func colors(_ places: [CGVector]) throws -> [[UInt8]] {
            let image = try XCTUnwrap(app.screenshot().image.cgImage)
            let width = Double(image.width), height = Double(image.height)
            return try places.map { place in
                var p = [UInt8](repeating: 0, count: 4)
                let context = try XCTUnwrap(CGContext(
                    data: &p, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
                context.draw(image, in: CGRect(x: -width * place.dx, y: -height * (1 - place.dy), width: width, height: height))
                return p
            }
        }
        /// The color at the top of the page, and at its foot beside the lists.
        func page() throws -> (top: [UInt8], foot: [UInt8]) {
            let found = try colors([CGVector(dx: 0.02, dy: 0.03), CGVector(dx: 0.02, dy: 0.6)])
            return (found[0], found[1])
        }
        let slider = app.sliders["明显程度"], blue = app.buttons["Rivulet 蓝"], amber = app.buttons["琥珀"], other = app.buttons["其他颜色"]
        let off = app.buttons["关"].firstMatch, weakest = app.buttons["最弱"], strongest = app.buttons["最强"]
        /// Drags the thumb by its middle, from one position towards another: the system's slider
        /// falls behind a slow finger.
        func drag(_ from: Double, _ to: Double) {
            let thumb = 37.0, frame = slider.frame
            func at(_ position: Double) -> XCUICoordinate {
                slider.coordinate(withNormalizedOffset: .zero)
                    .withOffset(CGVector(dx: thumb / 2 + position * (frame.width - thumb), dy: frame.height / 2))
            }
            at(from).press(forDuration: 0.05, thenDragTo: at(to), withVelocity: 200, thenHoldForDuration: 0.1)
        }
        XCTAssertTrue(slider.waitForExistence(timeout: 10))
        tap(blue)
        XCTAssertTrue(blue.isSelected)
        XCTAssertFalse(other.isSelected)
        strongest.tap()
        XCTAssertEqual(slider.value as? String, "最强")
        XCTAssertTrue(strongest.isSelected)
        let cold = try page()
        XCTAssertGreaterThan(Int(cold.top[2]), Int(cold.top[0]) + 10)

        amber.tap()
        XCTAssertTrue(amber.isSelected)
        XCTAssertFalse(blue.isSelected)
        let warm = try page()
        XCTAssertGreaterThan(Int(warm.top[0]), Int(warm.top[2]) + 10)

        drag(1, 0.4)
        let some = Int((slider.value as? String ?? "").dropLast()) ?? 0
        XCTAssertTrue((25...60).contains(some), "\(some)")
        // A finger lands a little under so small a name.
        weakest.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)).tap()
        XCTAssertEqual(slider.value as? String, "最弱")
        drag(0.2, 0)
        XCTAssertEqual(slider.value as? String, "关")
        XCTAssertTrue(off.isSelected)
        let plain = try page()
        XCTAssertLessThan(zip(plain.top, plain.foot).map { abs(Int($0) - Int($1)) }.max()!, 3)
        drag(0, 0.18)
        XCTAssertEqual(slider.value as? String, "最弱")
        off.tap()

        app.terminate()
        app.launch()
        XCTAssertTrue(slider.waitForExistence(timeout: 10))
        XCTAssertTrue(amber.isSelected)
        XCTAssertEqual(slider.value as? String, "关")

        // Any color of the system's picker, which the page takes behind the open picker.
        strongest.tap()
        other.tap()
        // Its grid is another process's, which draws it when it is ready: a purple, once it is
        // there and has stopped moving.
        let purple = CGVector(dx: 0.3, dy: 0.75)
        var seen: [UInt8] = []
        let drawn = expectation(for: NSPredicate { _, _ in
            guard let now = try? colors([purple])[0] else { return false }
            defer { seen = now }
            return now == seen && Int(now[2]) > Int(now[1]) + 40 && now[0] > now[1]
        }, evaluatedWith: nil)
        wait(for: [drawn], timeout: 15)
        app.coordinate(withNormalizedOffset: purple).tap()
        XCTAssertTrue(other.waitForExistence(timeout: 5))
        expectation(for: NSPredicate(format: "isSelected == true"), evaluatedWith: other)
        waitForExpectations(timeout: 5)
        XCTAssertFalse(amber.isSelected)
        let own = try page()
        XCTAssertGreaterThan(Int(own.top[2]), Int(own.top[1]))
        XCTAssertGreaterThan(Int(own.top[0]), Int(own.top[1]))
    }
}
#endif
