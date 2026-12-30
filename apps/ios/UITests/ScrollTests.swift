#if targetEnvironment(simulator)
import XCTest

/// Where the log and the connections stand while new ones come all the time.
final class ScrollTests: XCTestCase {
    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication { launch(arguments) }

    @MainActor
    private func launch(_ arguments: [String]) -> XCUIApplication {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchArguments = ["-sample", "YES"] + arguments
        app.launch()
        return app
    }

    @MainActor
    private func pass(_ seconds: TimeInterval) { RunLoop.current.run(until: .now + seconds) }

    /// Drags the list by hand, slowly enough that it does not run on.
    @MainActor
    private func drag(_ app: XCUIApplication, _ y: CGFloat, hold: TimeInterval = 0.4) {
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.7, dy: y > 0 ? 0.35 : 0.75))
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: y)), withVelocity: 700, thenHoldForDuration: hold)
    }

    /// The rows on the page that lie well within it, from the top, by their names.
    @MainActor
    private func rows(_ app: XCUIApplication, _ name: String) throws -> [(name: String, y: CGFloat)] {
        var found: [(name: String, y: CGFloat)] = []
        func walk(_ element: any XCUIElementSnapshot) {
            let range = element.label.range(of: name, options: .regularExpression)
            if let range, element.elementType == .staticText || element.elementType == .button, element.frame.minY > 215, element.frame.maxY < 740 {
                let name = String(element.label[range])
                if !found.contains(where: { $0.name == name }) { found.append((name, element.frame.minY)) }
            }
            element.children.forEach(walk)
        }
        walk(try app.snapshot())
        return found.sorted { $0.y < $1.y }
    }

    @MainActor private func lines(_ app: XCUIApplication) throws -> [(name: String, y: CGFloat)] { try rows(app, "line [0-9]+") }
    @MainActor private func sites(_ app: XCUIApplication) throws -> [(name: String, y: CGFloat)] { try rows(app, "site[0-9]+") }

    /// Checks that a row is where it was, or moved as far as told.
    private func assertStays(_ row: (name: String, y: CGFloat), in now: [(name: String, y: CGFloat)], moved: CGFloat = 0, within: CGFloat = 1.5,
                             _ what: String, line: UInt = #line) throws {
        let found = try XCTUnwrap(now.first { $0.name == row.name }, "\(row.name) is gone: \(what); there are \(now.map(\.name))", line: line)
        XCTAssertEqual(found.y, row.y + moved, accuracy: within, what, line: line)
    }

    /// Search with the keyboard, a line's sheet, and a filter.
    @MainActor
    func testLogSearchAndSheet() throws {
        let app = launch("-tab", "logs", "-busy", "2")
        pass(2)
        drag(app, 350)
        var read = try lines(app)[4]
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 330, dy: read.y + 6)).tap()
        XCTAssertTrue(app.buttons["完成"].waitForExistence(timeout: 3))
        pass(1.5)
        app.buttons["完成"].tap()
        pass(1.5)
        try assertStays(read, in: lines(app), "a line's sheet")
        let field = app.searchFields.firstMatch
        field.tap()
        field.typeText("line 13")
        pass(1.5)
        let found = try lines(app)
        XCTAssertFalse(found.isEmpty)
        XCTAssertTrue(found.allSatisfy { $0.name.hasPrefix("line 13") }, "\(found)")
        XCTAssertLessThan(found.count < 4 ? 0 : found[0].y, 300, "the matches fill the page")
        read = found[1]
        pass(3)
        try assertStays(read, in: lines(app), "lines that do not match")
    }

    /// The buffer drops its oldest lines meanwhile.
    @MainActor
    func testLogStaysAtTheLineBeingRead() throws {
        let app = launch("-tab", "logs", "-busy", "60")
        pass(12)
        drag(app, 300)
        let read = try lines(app)[4]
        pass(4)
        try assertStays(read, in: lines(app), "new lines")
        app.buttons["原文"].tap()
        pass(1)
        XCTAssertTrue(try lines(app).contains { $0.name == read.name }, "raw lines")
        app.buttons["事件"].tap()
        pass(1)
        try assertStays(read, in: lines(app), "events again")
        app.buttons["最新"].tap()
        pass(1)
        XCTAssertFalse(app.buttons["最新"].exists)
        XCTAssertFalse(try lines(app).contains { $0.name == read.name }, "the newest")
        // From far away again and again, right after the lines were of other heights.
        for _ in 0..<3 {
            drag(app, 300)
            pass(2)
            app.buttons["原文"].tap()
            app.buttons["事件"].tap()
            app.buttons["最新"].tap()
            pass(0.6)
            XCTAssertFalse(app.buttons["最新"].exists)
            XCTAssertGreaterThan(try XCTUnwrap(lines(app).last).y, 600, "nothing stands below the newest")
        }
    }

    @MainActor
    func testLogFollowsTheNewestUntilMoved() throws {
        let app = launch("-tab", "logs", "-busy", "2")
        pass(3)
        let end = try XCTUnwrap(lines(app).last)
        pass(4)
        let later = try XCTUnwrap(lines(app).last)
        XCTAssertNotEqual(end.name, later.name)
        XCTAssertGreaterThan(later.y, 640, "nothing stands below the newest")
        XCTAssertFalse(app.buttons["最新"].exists)
        drag(app, 120)
        XCTAssertTrue(app.buttons["最新"].waitForExistence(timeout: 2))
        let read = try lines(app)[3]
        pass(3)
        try assertStays(read, in: lines(app), "new lines")
    }

    @MainActor
    func testLogIsFoundAgainWhereItWasLeft() throws {
        let app = launch("-tab", "logs", "-busy", "2")
        pass(2)
        drag(app, 350)
        drag(app, 350)
        let read = try lines(app)[2]
        XCUIDevice.shared.orientation = .landscapeLeft
        pass(1.5)
        XCUIDevice.shared.orientation = .portrait
        pass(1.5)
        try assertStays(read, in: lines(app), "turned")
        app.tabBars.buttons["规则"].tap()
        pass(1)
        app.tabBars.buttons["更多"].tap()
        pass(2)
        try assertStays(read, in: lines(app), "another tab")
        XCUIDevice.shared.press(.home)
        pass(1)
        app.activate()
        pass(2)
        try assertStays(read, in: lines(app), "another app")
    }

    @MainActor
    func testLogIndexAndEarlierLines() throws {
        let app = launch("-tab", "logs", "-busy", "2")
        pass(2)
        let errors = app.buttons.matching(NSPredicate(format: "label CONTAINS '错误'")).firstMatch
        var last = Int.max
        for _ in 0..<3 {
            errors.tap()
            pass(0.8)
            let shown = try lines(app).compactMap { Int($0.name.dropFirst(5)) }
            let middle = try XCTUnwrap(shown.isEmpty ? nil : shown[shown.count / 2])
            XCTAssertLessThan(middle, last - 20, "\(shown)")
            last = middle
        }
        let earlier = app.buttons["更早的日志"]
        for _ in 0..<14 where !(earlier.exists && earlier.isHittable) { app.swipeDown(velocity: 7000) }
        pass(1)
        let oldest = try lines(app)[0]
        earlier.tap()
        pass(2)
        try assertStays(oldest, in: lines(app), "earlier lines")
        drag(app, 200)
        XCTAssertNotEqual(try lines(app)[0].name, oldest.name)
    }

    @MainActor
    func testConnectionsStayWhileOthersCome() throws {
        let app = launch("-tab", "insight", "-insightMode", "links", "-busy", "1")
        let controls = app.segmentedControls.firstMatch
        pass(2)
        drag(app, -60)
        var read = try sites(app)[3]
        pass(4)
        try assertStays(read, in: sites(app), "new connections")
        drag(app, -350)
        pass(0.5)
        XCTAssertFalse(controls.exists)
        read = try sites(app)[3]
        pass(3)
        try assertStays(read, in: sites(app), "new connections, further down")
        // The controls come back over the list.
        drag(app, 90, hold: 1.5)
        pass(0.5)
        XCTAssertTrue(controls.exists)
        read = try sites(app)[3]
        pass(3)
        try assertStays(read, in: sites(app), "new connections, under the controls")
        for _ in 0..<3 { app.swipeDown(velocity: 4000) }
        pass(2.5)
        XCTAssertTrue(controls.exists)
        let first = try sites(app)[0]
        pass(3)
        XCTAssertNotEqual(try sites(app)[0].name, first.name, "at the top it shows the newest")
    }

    @MainActor
    func testConnectionsAreFoundAgainWhereTheyWereLeft() throws {
        let app = launch("-tab", "insight", "-insightMode", "links", "-busy", "1")
        pass(2)
        drag(app, -400)
        drag(app, -200)
        pass(0.5)
        let read = try sites(app)[1]
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        pass(2)
        app.navigationBars.buttons.firstMatch.tap()
        pass(1.5)
        try assertStays(read, in: sites(app), "its page")
        app.tabBars.buttons["规则"].tap()
        pass(1)
        app.tabBars.buttons["洞察"].tap()
        pass(2)
        try assertStays(read, in: sites(app), "another tab")
        XCUIDevice.shared.press(.home)
        pass(1)
        app.activate()
        pass(2)
        try assertStays(read, in: sites(app), "another app")
    }

    /// Ten rows and the footer barely fill a phone. A hard pull can travel farther than
    /// the controls are tall, but only in the bounce. The list should settle just once.
    @MainActor
    func testShortListOfConnections() {
        let app = launch("-tab", "insight", "-insightMode", "links", "-busy", "1", "-insightQuery", "site206")
        defer { app.terminate() }
        let first = app.buttons.matching(identifier: "connection-row").firstMatch
        let filtered = expectation(for: NSPredicate(format: "label CONTAINS 'site2069'"), evaluatedWith: first)
        wait(for: [filtered], timeout: 10)
        let controls = app.segmentedControls.firstMatch, top = first.frame.minY
        for distance in [200.0, app.frame.height / 2] {
            drag(app, -distance)
            let bottom = first.frame.minY
            pass(1)
            XCTAssertEqual(first.frame.minY, bottom, accuracy: 1.5)
            XCTAssertTrue(controls.isHittable)
            drag(app, distance)
            XCTAssertEqual(first.frame.minY, top, accuracy: 1.5)
            XCTAssertTrue(controls.isHittable)
        }
    }

    /// A growing list that still fits keeps following new connections after a bounce.
    @MainActor
    func testConnectionsArriveDuringAPull() {
        let app = launch("-tab", "insight", "-insightMode", "links", "-busy", "1", "-insightQuery", "site208")
        defer { app.terminate() }
        let rows = app.buttons.matching(identifier: "connection-row"), first = rows.firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 8))
        XCTAssertTrue(rows.element(boundBy: 9).waitForNonExistence(timeout: 10))
        let top = first.frame.minY
        drag(app, -app.frame.height / 2, hold: 1.5)
        let latest = expectation(for: NSPredicate(format: "label CONTAINS 'site2089'"), evaluatedWith: first)
        wait(for: [latest], timeout: 12)
        XCTAssertEqual(first.frame.minY, top, accuracy: 1.5)
        XCTAssertTrue(app.segmentedControls.firstMatch.isHittable)
    }

    /// The rules and a connection's page stay where they are read, and are found again there.
    @MainActor
    func testOtherPagesAreFoundAgain() throws {
        for (tab, arguments) in [("规则", ["-tab", "rules"]), ("洞察", ["-tab", "insight", "-insightMode", "links", "-openFlow", "1"])] {
            let app = launch(["-busy", "2"] + arguments)
            pass(2.5)
            drag(app, -300)
            pass(0.5)
            func words() throws -> [(name: String, y: CGFloat)] { try rows(app, "^(ads|cn sites|udp|direct mode|分段与传输|网络与地址|首字节|到网站)$") }
            let read = try XCTUnwrap(words().first)
            pass(3)
            try assertStays(read, in: words(), "as it is read")
            app.tabBars.buttons["节点"].tap()
            pass(1)
            app.tabBars.buttons[tab].tap()
            pass(1.5)
            try assertStays(read, in: words(), "another tab")
            XCUIDevice.shared.press(.home)
            pass(1)
            app.activate()
            pass(1.5)
            try assertStays(read, in: words(), "another app")
        }
    }

    @MainActor
    func testLargeText() throws {
        let large = ["-busy", "2", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"]
        var app = launch(["-tab", "logs"] + large)
        pass(2)
        drag(app, 300)
        var read = try XCTUnwrap(lines(app).first)
        pass(3)
        try assertStays(read, in: lines(app), "the log")
        app = launch(["-tab", "insight", "-insightMode", "links"] + large)
        pass(2)
        drag(app, -300)
        pass(0.5)
        read = try XCTUnwrap(sites(app).first)
        pass(3)
        try assertStays(read, in: sites(app), "the connections")
    }

    @MainActor
    func testTheClockLeadsToTheTop() throws {
        let app = launch("-tab", "insight", "-insightMode", "links", "-busy", "1")
        pass(2)
        let top = try sites(app)[0].y
        for _ in 0..<2 { drag(app, -400) }
        let read = try sites(app)[1]
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 60, dy: 30)).tap()
        pass(2.5)
        XCTAssertFalse(try sites(app).contains { $0.name == read.name })
        let first = try sites(app)[0]
        // All the way, below the controls that came back.
        XCTAssertEqual(first.y, top, accuracy: 1.5)
        pass(3)
        XCTAssertNotEqual(try sites(app)[0].name, first.name)
        app.terminate()

        // In the log it leads away from the newest, whatever comes meanwhile.
        let log = launch("-tab", "logs", "-busy", "2")
        // A line that comes just then can take it back.
        for _ in 0..<3 where !log.buttons["最新"].exists {
            pass(2)
            log.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 60, dy: 30)).tap()
            pass(1)
        }
        pass(1.5)
        let oldest = try lines(log)[1]
        pass(1)
        try assertStays(oldest, in: lines(log), "the top of the log")
    }
}
#endif
