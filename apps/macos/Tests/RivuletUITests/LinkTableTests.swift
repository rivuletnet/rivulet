import AppKit
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI
@testable import RivuletViews

/// The connection list of a window: what each second makes of it, and what stays.
@MainActor @Suite struct LinkTableTests {
    typealias Sample = InsightConnectionsTests

    @MainActor private struct List {
        let window = WindowModel(store: KernelStore(connection: SampleKernel()))
        let board: LinkBoard
        let table: LinkTableModel
        var state: LinkInvestigation { window.links }
        var columns: LinkColumns { LinkColumns(width: 1000, state: state) }

        /// `height` holds a few rows: 26 each, 3 above the first and below the last.
        init(_ rows: [FlowRow], height: CGFloat = 136) {
            board = LinkBoard(FlowGroupsModel(store: window.store, flows: ConnectionsModel(store: window.store))) { [window] in window.links }
            table = LinkTableModel(window: window, state: window.links, board: board)
            table.scroll.frame = NSRect(x: 0, y: 0, width: 1000, height: height)
            show(rows)
        }

        func show(_ rows: [FlowRow], at end: UInt64 = 100_000) {
            state.paused = .init(end: end, network: nil, rows: rows, incomplete: false)
            table.show(LinkListing(board.model, state))
            update()
        }

        /// What SwiftUI does after the state changed.
        func update() {
            table.show(columns, selected: (state.inspected ?? state.reference)?.id, at: state.anchor)
            table.scroll.layoutSubtreeIfNeeded()
        }

        var rows: LinkRows { table.scroll.documentView as! LinkRows }
        func row(_ index: Int) -> LinkRow { rows.view(atColumn: 0, row: index, makeIfNecessary: true) as! LinkRow }
        func cell(_ field: LinkColumns.Field, _ index: Int) -> LinkCellLayer {
            row(index).cells[columns.fields.firstIndex { $0.id == field }!]
        }
        /// How far the row of `id` is below the top of what can be seen.
        func place(_ id: UInt64) -> CGFloat {
            rows.rect(ofRow: table.rows.firstIndex { $0.row.id == id }!).minY - table.scroll.contentView.bounds.minY
        }
        func scroll(to index: Int) {
            table.scroll.contentView.scroll(to: NSPoint(x: 0, y: CGFloat(index) * LinkRows.height))
        }
    }

    private func some(_ ids: some Sequence<UInt64>) -> [FlowRow] { ids.map { Sample.row(id: $0, started: 1_000 * $0) } }

    /// The rates of what is over are empty: every column still stands under its title.
    @Test func theCellsOfEveryRowStandUnderTheirTitles() {
        let list = List([Sample.row(id: 1), Sample.row(id: 2, state: "closed", extra: #""ended_ms": 9000, "end": {"reason": "completed"}"#)])
        let over = list.table.rows.firstIndex { $0.row.id == 2 }!
        #expect(list.cell(.down, over).isHidden && list.cell(.up, over).isHidden && !list.cell(.down, 1 - over).isHidden)
        var x = (list.row(0).bounds.width - list.columns.width) / 2
        for (at, column) in list.columns.fields.enumerated() {
            for row in 0...1 where !list.row(row).cells[at].isHidden {
                let frame = list.row(row).cells[at].frame
                #expect(frame.minX >= x - 0.5 && frame.maxX <= x + column.width + 0.5, "\(column.id)")
                #expect(column.id.alignment != .trailing || abs(frame.maxX - x - column.width) < 0.5)
            }
            x += column.width + list.columns.gap
        }
    }

    @Test func onlyWhatChangedIsDrawnAgain() {
        var row = Sample.row(id: 1)
        let list = List([row, Sample.row(id: 2)])
        for index in 0...1 { list.row(index).cells.forEach { $0.displayIfNeeded() } }
        func drawn() -> [[LinkColumns.Field]] {
            (0...1).map { index in zip(list.columns.fields, list.row(index).cells).filter { $1.needsDisplay() }.map(\.0.id) }
        }
        #expect(drawn() == [[], []])
        list.show([row, Sample.row(id: 2)])
        #expect(drawn() == [[], []])
        let at = list.table.rows.firstIndex { $0.row.id == 1 }!
        row.downRate = 2048
        list.show([row, Sample.row(id: 2)])
        #expect(drawn()[at] == [.down] && drawn()[1 - at] == [])
        list.row(at).cells.forEach { $0.displayIfNeeded() }
        // Taken into a window it is drawn again only for another resolution.
        list.row(0).viewDidChangeBackingProperties()
        #expect(drawn() == [[], []])
        let cell = list.cell(.target, 0)
        cell.place(in: NSRect(x: 0, y: 0, width: 300, height: LinkRows.height), .leading, scale: 1)
        cell.displayIfNeeded()
        cell.place(in: NSRect(x: 0, y: 0, width: 300, height: LinkRows.height), .leading, scale: 2)
        #expect(cell.contentsScale == 2 && cell.needsDisplay())
    }

    @Test func arrivalsLeaveWhatIsBeingReadWhereItIs() {
        let list = List(some(1...40))
        #expect(list.place(40) == 3)
        list.scroll(to: 10)
        #expect(list.place(30) == 0 && list.state.anchor?.id == 30)
        list.show(some(1...43))
        #expect(list.place(30) == 0)
        // The row it stood at went: the next one stays where it was.
        list.show(some((1...43).filter { $0 != 30 }))
        #expect(list.place(29) == 26 && list.state.anchor?.id == 29)
        list.state.anchor = nil
        list.update()
        #expect(list.place(43) == 3)
    }

    /// There is no way back to the top to offer when all of it is in sight.
    @Test func aListThatFitsStandsAtItsTop() {
        let list = List(some(1...40))
        list.scroll(to: 37)
        #expect(list.state.anchor?.id != 40)
        list.show(some(1...4))
        #expect(list.state.anchor?.id == 4 && list.place(4) == 3)
        list.table.scroll.frame.size.height = 60
        list.state.anchor = list.table.rows[1].id
        list.update()
        #expect(list.state.anchor?.id == 3)
        list.table.scroll.frame.size.height = 136
        list.table.scroll.layoutSubtreeIfNeeded()
        #expect(list.state.anchor?.id == 4)
    }

    @Test func aListAtItsTopFollowsWhatComesUnlessItIsPointedAt() {
        let list = List(some(1...40))
        list.show(some(1...41))
        #expect(list.place(41) == 3)
        list.table.pointed(at: 2, inside: true)
        #expect(list.row(2).look.hovered && !list.row(1).look.hovered)
        list.show(some(1...42))
        #expect(list.place(41) == 3)
        list.table.pointed(at: nil, inside: false)
        list.update()
        #expect(list.place(42) == 3 && (0...4).allSatisfy { !list.row($0).look.hovered })
    }

    @Test func theArrowsGoThroughTheRowsAndKeepTheOneReadInSight() {
        let list = List(some(1...40))
        #expect(list.table.step(1) && list.state.inspected?.id.id == 40)
        for _ in 0..<9 { #expect(list.table.step(1)) }
        list.update()
        #expect(list.state.inspected?.id.id == 31)
        #expect(list.place(31) >= 0 && list.place(31) + LinkRows.height <= 136)
        #expect(list.row(9).look.selected && list.row(9).isAccessibilitySelected() && !list.row(8).look.selected)
        #expect(list.table.step(-1) && list.state.inspected?.id.id == 32)
        list.state.back()
        list.update()
        #expect((0..<40).allSatisfy { !list.row($0).look.selected })
        #expect(!List([]).table.step(1))
    }

    /// The mouse as the system hands it to the table, 7 points of which on either side are no row.
    @Test func theMouseReadsTheRowItWentDownOn() throws {
        let list = List(some(1...40))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 136), styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = list.table.scroll
        list.update()
        let rows = list.rows
        func event(_ type: NSEvent.EventType, _ row: Int, x: CGFloat = 300, _ keys: NSEvent.ModifierFlags = []) -> NSEvent {
            let point = rows.convert(NSPoint(x: x, y: (CGFloat(row) + 0.5) * LinkRows.height), to: nil)
            return NSEvent.mouseEvent(with: type, location: point, modifierFlags: keys, timestamp: 0, windowNumber: window.windowNumber, context: nil,
                                      eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        rows.mouseMoved(with: event(.mouseMoved, 2))
        #expect((0...4).filter { list.row($0).look.hovered } == [2] && list.state.held)
        rows.mouseMoved(with: event(.mouseMoved, 2, x: 3))
        #expect((0...4).allSatisfy { !list.row($0).look.hovered } && list.state.held)
        rows.mouseDown(with: event(.leftMouseDown, 1))
        #expect(list.row(1).look.pressed)
        rows.mouseDragged(with: event(.leftMouseDragged, 3))
        #expect(!list.row(1).look.pressed)
        rows.mouseUp(with: event(.leftMouseUp, 3))
        #expect(list.state.inspected == nil)
        rows.mouseDown(with: event(.leftMouseDown, 1))
        rows.mouseUp(with: event(.leftMouseUp, 1))
        #expect(list.state.inspected?.id.id == 39 && window.firstResponder === rows && !list.row(1).look.pressed)
        // The menu is of the row under the pointer, which does not become the one read.
        #expect(rows.menu(for: event(.rightMouseDown, 3)) != nil && list.state.inspected?.id.id == 39)
        #expect(rows.menu(for: event(.rightMouseDown, 3, x: 3)) == nil)
        // A click with Control held is a right click.
        var shown = 0
        rows.present = { _, _, _ in shown += 1 }
        rows.mouseDown(with: event(.leftMouseDown, 3, .control))
        #expect(shown == 1 && !list.row(3).look.pressed)
        rows.mouseUp(with: event(.leftMouseUp, 3, .control))
        #expect(list.state.inspected?.id.id == 39)
    }

    /// The details that open over the list's end push the row they are about into view.
    @Test func theRowReadStaysInSightWhenTheDetailsTakeRoom() {
        let list = List(some(1...40), height: 400)
        for _ in 0..<12 { _ = list.table.step(1) }
        list.update()
        list.table.scroll.frame.size.height = 136
        list.table.scroll.layoutSubtreeIfNeeded()
        #expect(list.place(29) >= 0 && list.place(29) + LinkRows.height <= 136)
    }

    @Test func aRowIsReadOutAsOneButton() throws {
        let list = List([Sample.row(id: 7)])
        let row = list.row(0), trace = list.table.rows[0]
        #expect(row.isAccessibilityElement() && row.accessibilityRole() == .button && !row.isAccessibilitySelected())
        let words = try #require(row.accessibilityLabel()).components(separatedBy: ", ")
        #expect(words.contains(trace.exit.title) && words.contains("audio.spotifycdn.com:443"))
        #expect(words.first == trace.row.resultLabel)
        #expect(row.accessibilityPerformPress() && list.state.inspected?.id == trace.id)
    }
}

/// The one listing behind the window's parts.
@MainActor @Suite struct LinkBoardTests {
    typealias Sample = InsightConnectionsTests

    private func board() -> (WindowModel, LinkBoard) {
        let window = WindowModel(store: KernelStore(connection: SampleKernel()))
        return (window, LinkBoard(FlowGroupsModel(store: window.store, flows: ConnectionsModel(store: window.store))) { [window] in window.links })
    }

    private func frame(_ rows: [FlowRow]) -> ConnectionTimeline.Frame { .init(end: 100_000, network: nil, rows: rows, incomplete: false) }

    /// What changes together makes one listing, and nobody hears of a part that stayed.
    @Test func changesTogetherMakeOneListing() async {
        let (window, board) = board()
        var listings = 0
        board.follow { _ in listings += 1 }
        #expect(listings == 1 && board.first == nil)
        window.links.paused = frame([Sample.row(id: 1)])
        window.links.axis = .exit
        window.links.search = "spotify"
        #expect(await until { board.first?.id == 1 })
        #expect(listings == 2 && board.totals[.active] == 1 && board.groups.map(\.point.title) == ["company-naive"])
        nonisolated(unsafe) var heard = false
        withObservationTracking { _ = (board.totals, board.groups, board.counts, board.first, board.count, board.incomplete) } onChange: { heard = true }
        var row = Sample.row(id: 1)
        row.downRate = 9
        window.links.paused = frame([row])
        #expect(await until { board.moving.down == 9 })
        #expect(listings == 3 && !heard)
    }

    @Test func nothingIsWorkedOutWhileNobodyCanSeeIt() async {
        let (window, board) = board()
        board.seen = false
        var listings = 0
        board.follow { _ in listings += 1 }
        for id in 1...3 {
            window.links.paused = frame([Sample.row(id: UInt64(id))])
            for _ in 0..<20 { await Task.yield() }
        }
        #expect(listings == 1 && board.first == nil)
        board.seen = true
        #expect(listings == 2 && board.first?.id == 3)
    }
}

@MainActor @Suite struct AppPictureTests {
    /// What is kept of an icon is what the system draws at that size.
    @Test(arguments: [15, 20], [1.0, 2.0]) func aKeptIconLooksAsTheSystemDrawsIt(_ size: Int, _ scale: Double) throws {
        let app = "com.apple.Safari", side = CGFloat(size), pixels = size * Int(scale)
        guard let icon = AppIdentities.shared.identity(app)?.icon else { return }
        let picture = try #require(AppIdentities.shared.picture(app, size: side, scale: scale, dark: false))
        func drawn(_ body: (CGContext, NSRect) -> Void) -> [UInt8] {
            var bytes = [UInt8](repeating: 0, count: pixels * pixels * 4)
            let context = CGContext(data: &bytes, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: pixels * 4,
                                    space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            context.scaleBy(x: scale, y: scale)
            body(context, NSRect(x: 0, y: 0, width: side, height: side))
            return bytes
        }
        let kept = drawn { $0.draw(picture, in: $1) }
        let fresh = drawn { context, place in
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
            NSAppearance(named: .aqua)!.performAsCurrentDrawingAppearance { icon.draw(in: place) }
            NSGraphicsContext.restoreGraphicsState()
        }
        #expect(kept.contains { $0 > 0 } && zip(kept, fresh).allSatisfy { abs(Int($0) - Int($1)) <= 2 })
        #expect(AppIdentities.shared.picture(app, size: side, scale: scale, dark: false) === picture)
    }
}
