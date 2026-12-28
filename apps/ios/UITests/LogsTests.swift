#if targetEnvironment(simulator)
import XCTest

/// Only the built-in sample kernel. No VPN profile, entitlement or external service.
final class LogsTests: XCTestCase {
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

    /// The index goes to an error and holds the page there; 最新 follows again.
    @MainActor
    func testTheIndexShowsAnErrorAndTheNewestComesBack() {
        let app = launch("-tab", "logs")
        defer { app.terminate() }
        let errors = app.buttons.matching(NSPredicate(format: "label CONTAINS '错误'")).firstMatch
        tap(errors)
        let line = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS '出错 · 出站超时'")).firstMatch
        XCTAssertTrue(line.waitForExistence(timeout: 5))
        let shown = app.windows.firstMatch.frame
        RunLoop.current.run(until: .now + 1)
        let y = line.frame.midY / shown.height
        XCTAssertTrue(y > 0.25 && y < 0.8, "the error is at \(y)")
        tap(app.buttons["最新"])
        XCTAssertTrue(app.buttons["最新"].waitForNonExistence(timeout: 5))
    }

    /// A line found by searching shows among the ones around it, and the search comes back.
    @MainActor
    func testAFoundLineShowsWhatHappenedAroundIt() {
        let app = launch("-tab", "logs")
        defer { app.terminate() }
        let field = app.searchFields.firstMatch
        tap(field)
        field.typeText("IMG_2041")
        let line = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'IMG_2041'")).firstMatch
        XCTAssertTrue(line.waitForExistence(timeout: 5))
        // The device's name in the middle is a link; the rest of the line opens it.
        line.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap()
        tap(app.buttons["上下文"])
        tap(app.buttons["返回筛选"])
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        XCTAssertEqual(field.value as? String, "IMG_2041")
    }
}
#endif
