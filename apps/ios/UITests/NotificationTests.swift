#if targetEnvironment(simulator)
import XCTest

/// The app's own notification of files that arrived, with sample data, and the button of one the
/// network extension posts, which itself needs a device.
final class NotificationTests: XCTestCase {
    @MainActor
    func testFilesThatArriveTogetherAreToldOnceAndOpenInFiles() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-notices", "none", "-files", "5"]
        app.launch()
        defer { app.terminate() }
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let allow = system.alerts.buttons.matching(NSPredicate(format: "label IN {'允许', 'Allow'}")).firstMatch
        if allow.waitForExistence(timeout: 3) { allow.tap() }

        let banner = system.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS '来自 mac 的 5 个文件已存好'")).firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 15))
        XCTAssertFalse(app.alerts.firstMatch.exists)
        banner.tap()
        let files = XCUIApplication(bundleIdentifier: "com.apple.DocumentsApp")
        XCTAssertTrue(files.wait(for: .runningForeground, timeout: 10))
        // The system opens a folder's parent, with the folder in it.
        let folder = files.cells.matching(NSPredicate(format: "identifier BEGINSWITH 'Rivulet'")).firstMatch
        XCTAssertTrue(folder.waitForExistence(timeout: 10))
    }

    /// 不再允许 on the notification that a device looks at this one ends that without opening the app.
    @MainActor
    func testTheNotificationOfADeviceThatLooksEndsIt() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES", "-notices", "none", "-links", "viewing", "-tab", "devices"]
        app.launch()
        defer { app.terminate() }
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let allow = system.alerts.buttons.matching(NSPredicate(format: "label IN {'允许', 'Allow'}")).firstMatch
        if allow.waitForExistence(timeout: 3) { allow.tap() }
        XCTAssertTrue(app.staticTexts["正在查看"].waitForExistence(timeout: 5))
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 5) || app.state == .runningBackgroundSuspended)

        // It comes without a banner, into the list.
        let told = system.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS '书房的 Mac 正在查看这台设备'")).firstMatch
        XCTAssertFalse(told.waitForExistence(timeout: 2))
        system.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.005)).press(
            forDuration: 0.1, thenDragTo: system.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.8)))
        XCTAssertTrue(told.waitForExistence(timeout: 5))
        func picture(_ name: String) {
            let picture = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
            picture.name = name
            picture.lifetime = .keepAlways
            add(picture)
        }
        // The simulator's lock screen does not take a long press; what a swipe shows opens the same.
        _ = told.waitForNonExistence(timeout: 1.5)
        picture("list")
        told.swipeLeft(velocity: .slow)
        let view = system.buttons["查看"].firstMatch
        XCTAssertTrue(view.waitForExistence(timeout: 5))
        view.tap()
        let close = system.buttons["不再允许"].firstMatch
        XCTAssertTrue(close.waitForExistence(timeout: 5))
        picture("open")
        close.tap()
        XCTAssertFalse(app.wait(for: .runningForeground, timeout: 2))

        app.activate()
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH '书房的 Mac'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertFalse(row.label.contains("允许接入") || row.label.contains("正在查看"), row.label)
    }
}
#endif
