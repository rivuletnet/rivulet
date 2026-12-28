#if targetEnvironment(simulator)
import XCTest

/// A page whose data is still being read does not say that there is none of it.
final class UnreadTests: XCTestCase {
    /// Everything written on the page, but for the tab bar.
    @MainActor
    private func words(_ app: XCUIApplication) throws -> [String] {
        var found: [String] = []
        func walk(_ element: any XCUIElementSnapshot) {
            // A switch that is off says 0.
            guard ![.tabBar, .statusBar, .switch].contains(element.elementType) else { return }
            found += [element.label, element.value as? String ?? ""].filter { !$0.isEmpty }
            element.children.forEach(walk)
        }
        walk(try app.snapshot())
        return found
    }

    @MainActor
    func testNothingIsSaidToBeNoneBeforeItIsRead() throws {
        for page in ["overview", "nodes", "insight links", "insight discoveries", "rules", "config", "logs", "tailscale", "wireguard", "devices", "settings"] {
            let names = page.split(separator: " ").map(String.init)
            let app = XCUIApplication()
            app.launchArguments = ["-sample", "YES", "-slow", "20000", "-tab", names[0]] + (names.count > 1 ? ["-insightMode", names[1]] : [])
            app.launch()
            RunLoop.current.run(until: .now + 1)
            let none = try words(app).filter { $0.contains("没有") || $0.contains("暂无") || $0.contains(/(^|\s)0(\s|$)/) }
            XCTAssertEqual(none, [], page)
            app.terminate()
        }
    }
}
#endif
