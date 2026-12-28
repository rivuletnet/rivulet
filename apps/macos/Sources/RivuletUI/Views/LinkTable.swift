import RivuletControl
import SwiftUI

/// The rows of the connection list. AppKit's table keeps only those on screen, and each
/// second draws the cells whose words changed. The rows come from the board, not through here.
struct LinkTable: NSViewRepresentable {
    let window: WindowModel
    let state: LinkInvestigation
    let board: LinkBoard
    let columns: LinkColumns

    func makeCoordinator() -> LinkTableModel { LinkTableModel(window: window, state: state, board: board) }

    func makeNSView(context: Context) -> NSScrollView { context.coordinator.scroll }

    func updateNSView(_ view: NSScrollView, context: Context) {
        context.coordinator.show(columns, selected: (state.inspected ?? state.reference)?.id, at: state.anchor)
    }

    static func dismantleNSView(_ view: NSScrollView, coordinator: LinkTableModel) { coordinator.pointed(at: nil, inside: false) }
}

@MainActor
final class LinkTableModel: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    let window: WindowModel
    let state: LinkInvestigation
    let model: FlowGroupsModel
    let scroll = NSScrollView()
    private let table = LinkRows()
    private(set) var rows: [LinkTrace] = []
    private(set) var columns: LinkColumns?
    private var now: UInt64 = 0
    private var selected: FlowRecord?
    /// The row the list stands at and how far below the top it is; the first one rests there.
    private var anchor: FlowRecord?
    private var place: CGFloat = 0
    private var height: CGFloat = 0
    /// The list moves by itself, not by someone scrolling it.
    private var placing = false
    private(set) var hovering = false
    private var hovered: FlowRecord?
    private var pressed: FlowRecord?

    /// Above the first row and below the last.
    private static let margin: CGFloat = 3

    init(window: WindowModel, state: LinkInvestigation, board: LinkBoard) {
        self.window = window
        self.state = state
        model = board.model
        super.init()
        table.owner = self
        table.addTableColumn(NSTableColumn(identifier: .init("connection")))
        table.dataSource = self
        table.delegate = self
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.automaticallyAdjustsContentInsets = false
        scroll.contentInsets = NSEdgeInsets(top: Self.margin, left: 0, bottom: Self.margin, right: 0)
        scroll.scrollerInsets = NSEdgeInsets(top: -Self.margin, left: 0, bottom: -Self.margin, right: 0)
        scroll.contentView.postsBoundsChangedNotifications = true
        scroll.contentView.postsFrameChangedNotifications = true
        NotificationCenter.default.addObserver(self, selector: #selector(moved), name: NSView.boundsDidChangeNotification, object: scroll.contentView)
        NotificationCenter.default.addObserver(self, selector: #selector(resized), name: NSView.frameDidChangeNotification, object: scroll.contentView)
        board.follow { [weak self] in self?.show($0) }
    }

    // MARK: What it shows

    func show(_ listing: LinkListing) {
        let next = listing.pool.visible
        now = listing.frame.end
        // The connection chosen can change with the listing, and before the views hear of it.
        selected = (state.inspected ?? state.reference)?.id
        placing = true
        defer { placing = false }
        let first = rows.first?.id, top = -scroll.contentView.bounds.minY
        take(next)
        if anchor != state.anchor {
            (anchor, place) = (state.anchor, 0)
        } else if let first, first != next.first?.id {
            state.advance(from: first, to: next.first?.id)
            if anchor != state.anchor { (anchor, place) = (state.anchor, state.anchor == first ? top : 0) }
        }
        stand()
        refill()
    }

    /// The same rows in other columns, with another one chosen, or standing elsewhere.
    func show(_ columns: LinkColumns, selected: FlowRecord?, at anchor: FlowRecord?) {
        if columns != self.columns || selected != self.selected {
            (self.columns, self.selected) = (columns, selected)
            refill()
        }
        if anchor != self.anchor {
            placing = true
            defer { placing = false }
            (self.anchor, place) = (anchor, 0)
            stand()
        }
    }

    private func refill() {
        table.enumerateAvailableRowViews { view, row in
            if let cells = view.view(atColumn: 0) as? LinkRow { fill(cells, row) }
        }
    }

    /// The rows in place of those before: what went and what came, or all of them when the
    /// others changed places.
    private func take(_ next: [LinkTrace]) {
        let old = rows
        rows = next
        if old.count == next.count, zip(old, next).allSatisfy({ $0.id == $1.id }) { return }
        let was = Set(old.map(\.id)), now = Set(next.map(\.id))
        // The row it stood at went: the next one that did not takes over.
        if let anchor, !now.contains(anchor), let at = old.firstIndex(where: { $0.id == anchor }),
           let heir = old[at...].firstIndex(where: { now.contains($0.id) }) {
            self.anchor = old[heir].id
            place += CGFloat(heir - at) * LinkRows.height
            state.anchor = self.anchor
        }
        let gone = IndexSet(old.indices.filter { !now.contains(old[$0].id) }), come = IndexSet(next.indices.filter { !was.contains(next[$0].id) })
        let stayed = old.lazy.map(\.id).filter(now.contains), stay = next.lazy.map(\.id).filter(was.contains)
        guard !old.isEmpty, stayed.elementsEqual(stay) else { return table.reloadData() }
        table.beginUpdates()
        table.removeRows(at: gone, withAnimation: [])
        table.insertRows(at: come, withAnimation: [])
        table.endUpdates()
    }

    private func fill(_ cells: LinkRow, _ row: Int) {
        guard let columns, rows.indices.contains(row) else { return }
        let trace = rows[row]
        cells.show(trace, columns, at: now, .init(selected: trace.id == selected, pressed: trace.id == pressed, hovered: trace.id == hovered,
                                                  alternate: !row.isMultiple(of: 2)))
    }

    /// The row of `id`, as it is on screen.
    private func refill(_ id: FlowRecord?) {
        guard let id, let row = rows.firstIndex(where: { $0.id == id }),
              let cells = table.view(atColumn: 0, row: row, makeIfNecessary: false) as? LinkRow else { return }
        fill(cells, row)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        let cells = table.makeView(withIdentifier: LinkRow.identifier, owner: nil) as? LinkRow ?? LinkRow(self)
        fill(cells, row)
        return cells
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

    // MARK: Where it stands

    /// Scrolls to where it is to stand. A list that fits stands at its top.
    private func stand() {
        let clip = scroll.contentView
        if clip.frame.height >= CGFloat(rows.count) * LinkRows.height + 2 * Self.margin, let anchor, anchor != rows.first?.id {
            self.anchor = rows.first?.id
            state.anchor = self.anchor
        }
        guard let row = anchor == nil ? 0 : rows.firstIndex(where: { $0.id == anchor }) else { return }
        // At the very top it rests below the margin, and stays there when others come above it.
        if row == 0 { place = Self.margin }
        var bounds = clip.bounds
        bounds.origin.y = CGFloat(row) * LinkRows.height - place
        let to = clip.constrainBoundsRect(bounds).origin
        guard to != clip.bounds.origin else { return }
        clip.setBoundsOrigin(to)
        scroll.reflectScrolledClipView(clip)
    }

    /// Someone scrolled: the row at the top is where the list stands.
    @objc private func moved() {
        guard !placing, !rows.isEmpty else { return }
        let row = min(rows.count - 1, max(0, Int(((scroll.contentView.bounds.minY + LinkRows.height / 2) / LinkRows.height).rounded(.down))))
        (anchor, place) = (rows[row].id, CGFloat(row) * LinkRows.height - scroll.contentView.bounds.minY)
        if state.anchor != anchor { state.anchor = anchor }
        table.point()
    }

    /// The details below took room: the row they are about stays in view.
    @objc private func resized() {
        let height = scroll.contentView.frame.height
        placing = true
        defer { (self.height, placing) = (height, false) }
        stand()
        if height < self.height, let row = rows.firstIndex(where: { $0.id == selected }) { reveal(row) }
    }

    private func reveal(_ row: Int) { table.scrollRowToVisible(row) }

    // MARK: What is done to it

    var time: UInt64 { state.paused?.end ?? InsightInterval.ms(Date()) + 1 }

    func trace(_ row: Int) -> LinkTrace? { rows.indices.contains(row) ? rows[row] : nil }

    func pointed(at row: Int?, inside: Bool) {
        let previous = hovered
        hovered = row.flatMap(trace)?.id
        if previous != hovered {
            refill(previous)
            refill(hovered)
        }
        if hovering != inside {
            hovering = inside
            state.pointed(inside, top: rows.first?.id)
        }
    }

    func press(_ row: Int?) {
        let previous = pressed
        pressed = row.flatMap(trace)?.id
        guard previous != pressed else { return }
        refill(previous)
        refill(pressed)
    }

    func choose(_ trace: LinkTrace) {
        table.window?.makeFirstResponder(table)
        state.inspect(trace, at: time)
    }

    /// Whether there was a row to go to.
    func step(_ delta: Int) -> Bool {
        let current = (state.inspected ?? state.reference)?.id
        guard let row = rows.firstIndex(where: { $0.id == current }).map({ $0 + delta }) ?? (rows.isEmpty ? nil : 0), let trace = trace(row) else { return false }
        state.inspect(trace, at: time)
        reveal(row)
        return true
    }

    func menu(_ trace: LinkTrace) -> NSMenu {
        NSHostingMenu(rootView: LinkMenu(state: state, model: model, trace: trace, at: time))
    }
}

/// The table: a click reads a connection, and nothing in it is selected, edited or dragged.
final class LinkRows: NSTableView {
    static let height: CGFloat = 26
    /// Beside the rows.
    private static let margin: CGFloat = 7
    weak var owner: LinkTableModel?

    init() {
        super.init(frame: .zero)
        style = .plain
        headerView = nil
        rowHeight = Self.height
        intercellSpacing = .zero
        backgroundColor = .clear
        selectionHighlightStyle = .none
        focusRingType = .none
        allowsTypeSelect = false
        columnAutoresizingStyle = .firstColumnOnlyAutoresizingStyle
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.inVisibleRect, .activeInActiveApp, .mouseEnteredAndExited, .mouseMoved], owner: self))
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override func frameOfCell(atColumn column: Int, row: Int) -> NSRect { rect(ofRow: row).insetBy(dx: Self.margin, dy: 0) }

    private func row(under point: NSPoint) -> Int? {
        let row = row(at: point)
        return row >= 0 && frameOfCell(atColumn: 0, row: row).contains(point) ? row : nil
    }

    private func row(_ event: NSEvent) -> Int? { row(under: convert(event.locationInWindow, from: nil)) }

    // MARK: Pointer

    override func mouseMoved(with event: NSEvent) { owner?.pointed(at: row(event), inside: true) }
    override func mouseEntered(with event: NSEvent) { owner?.pointed(at: row(event), inside: true) }
    override func mouseExited(with event: NSEvent) { owner?.pointed(at: nil, inside: false) }

    /// Another row came under a pointer that did not move.
    func point() {
        guard let window, let hovering = owner?.hovering, hovering else { return }
        owner?.pointed(at: row(under: convert(window.mouseLocationOutsideOfEventStream, from: nil)), inside: true)
    }

    private var down: Int?
    /// Shows a menu where the pointer is.
    var present: (NSMenu, NSEvent, NSView) -> Void = { NSMenu.popUpContextMenu($0, with: $1, for: $2) }

    override func mouseDown(with event: NSEvent) {
        // A click with Control held is a right click, which the system leaves to the view.
        if event.modifierFlags.contains(.control) {
            if let menu = menu(for: event) { present(menu, event, self) }
            return
        }
        down = row(event)
        owner?.press(down)
    }

    override func mouseDragged(with event: NSEvent) { owner?.press(row(event) == down ? down : nil) }

    override func mouseUp(with event: NSEvent) {
        defer { down = nil }
        owner?.press(nil)
        if let down, row(event) == down, let trace = owner?.trace(down) { owner?.choose(trace) }
    }

    override func menu(for event: NSEvent) -> NSMenu? { row(event).flatMap { owner?.trace($0) }.flatMap { owner?.menu($0) } }

    // MARK: Keys

    override func keyDown(with event: NSEvent) {
        let done = switch event.specialKey {
        case .downArrow: owner?.step(1) == true
        case .upArrow: owner?.step(-1) == true
        default: false
        }
        if done { return }
        if event.charactersIgnoringModifiers == "\u{1b}" { owner?.state.back() } else { enclosingScrollView?.nextResponder?.keyDown(with: event) }
    }

    /// Where the keys go when the list appears.
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard let window else { return }
        window.initialFirstResponder = self
        if window.firstResponder === window { window.makeFirstResponder(self) }
    }
}

/// One connection: its cells, each a layer that is drawn when what it shows changes.
final class LinkRow: NSView, NSViewToolTipOwner {
    static let identifier = NSUserInterfaceItemIdentifier("connection")

    struct Look: Equatable { var selected, pressed, hovered, alternate: Bool }

    private weak var owner: LinkTableModel?
    private(set) var trace: LinkTrace?
    private var columns: LinkColumns?
    private var now: UInt64 = 0
    private(set) var look = Look(selected: false, pressed: false, hovered: false, alternate: false)
    private(set) var cells: [LinkCellLayer] = []
    /// Around the chosen one.
    private var ring: CAShapeLayer?

    init(_ owner: LinkTableModel) {
        self.owner = owner
        super.init(frame: .zero)
        identifier = Self.identifier
        wantsLayer = true
        layer?.cornerRadius = 6
        layer?.cornerCurve = .continuous
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override var isFlipped: Bool { true }
    override var wantsUpdateLayer: Bool { true }

    func show(_ trace: LinkTrace, _ columns: LinkColumns, at now: UInt64, _ look: Look) {
        let laid = columns != self.columns
        if self.look != look { needsDisplay = true }
        (self.trace, self.columns, self.now, self.look) = (trace, columns, now, look)
        if laid {
            while cells.count < columns.fields.count {
                let cell = LinkCellLayer()
                layer?.addSublayer(cell)
                cells.append(cell)
            }
            while cells.count > columns.fields.count { cells.removeLast().removeFromSuperlayer() }
            needsDisplay = true
        }
        for (cell, column) in zip(cells, columns.fields) {
            cell.show(LinkCell(column.id, trace, in: columns, at: now, selected: look.selected), again: laid)
        }
        if laid { needsLayout = true }
        place()
    }

    /// Where the columns begin: they are centered.
    private var start: CGFloat { (bounds.width - (columns?.width ?? 0)) / 2 }

    private func place() {
        guard let columns else { return }
        var x = start
        // A row is filled before the table takes it in.
        let scale = (window ?? owner?.scroll.window)?.backingScaleFactor ?? 2
        for (cell, column) in zip(cells, columns.fields) {
            cell.place(in: NSRect(x: x, y: 0, width: column.width, height: bounds.height), column.id.alignment, scale: scale)
            x += column.width + columns.gap
        }
    }

    override func layout() {
        super.layout()
        place()
        removeAllToolTips()
        guard let columns else { return }
        var x = start
        for column in columns.fields {
            addToolTip(NSRect(x: x, y: 0, width: column.width, height: bounds.height), owner: self, userData: nil)
            x += column.width + columns.gap
        }
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        place()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
        cells.forEach { $0.setNeedsDisplay() }
    }

    override func updateLayer() {
        guard let layer else { return }
        cells.forEach { $0.appearance = effectiveAppearance }
        ring?.removeFromSuperlayer()
        ring = nil
        if look.selected {
            layer.backgroundColor = NSColor.selectedContentBackgroundColor.cgColor
            let ring = CAShapeLayer()
            ring.path = RoundedRectangle(cornerRadius: 6, style: .continuous).inset(by: 0.5).path(in: bounds).cgPath
            ring.fillColor = nil
            ring.strokeColor = NSColor(Theme.onAccent.opacity(NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast ? 0.95 : 0.11)).cgColor
            ring.contentsScale = window?.backingScaleFactor ?? 2
            layer.insertSublayer(ring, at: 0)
            self.ring = ring
        } else {
            layer.backgroundColor = NSColor(Theme.fill.opacity(look.pressed ? 1.6 : look.hovered ? 1.2 : look.alternate ? 0.72 : 0)).cgColor
        }
    }

    func view(_ view: NSView, stringForToolTip tag: NSView.ToolTipTag, point: NSPoint, userData: UnsafeMutableRawPointer?) -> String {
        cells.first { !$0.isHidden && $0.frame.minX...$0.frame.maxX ~= point.x }?.cell?.help ?? ""
    }

    // MARK: Read out

    override func accessibilityLabel() -> String? { cells.compactMap { $0.cell?.spoken }.joined(separator: ", ") }

    override func accessibilityHelp() -> String? {
        cells.compactMap { $0.cell?.spoken == nil ? nil : $0.cell?.help }.joined(separator: ", ")
    }

    override func isAccessibilityEnabled() -> Bool { true }

    override func isAccessibilitySelected() -> Bool { look.selected }

    override func accessibilityPerformPress() -> Bool {
        guard let trace else { return false }
        owner?.choose(trace)
        return true
    }

    override func accessibilityPerformShowMenu() -> Bool {
        guard let trace, let menu = owner?.menu(trace) else { return false }
        return menu.popUp(positioning: nil, at: NSPoint(x: bounds.midX, y: bounds.midY), in: self)
    }
}

final class LinkCellLayer: CALayer {
    private(set) var cell: LinkCell?
    private var room = NSSize.zero
    private var fits: CGFloat = 0
    var appearance: NSAppearance?

    func show(_ cell: LinkCell?, again: Bool) {
        guard again || cell != self.cell else { return }
        self.cell = cell
        fits = 0
        isHidden = cell == nil
        setNeedsDisplay()
    }

    /// Takes its place in a column: only as wide as what it shows.
    @MainActor func place(in column: NSRect, _ alignment: Alignment, scale: CGFloat) {
        guard let cell else { return }
        if fits != column.width || contentsScale != scale {
            fits = column.width
            contentsScale = scale
            setNeedsDisplay()
            let size = cell.room(in: column.width)
            room = NSSize(width: (size.width * scale).rounded(.up) / scale, height: (size.height * scale).rounded(.up) / scale)
        }
        let spare = column.width - room.width
        let x = column.minX + (alignment == .trailing ? spare : alignment == .center ? (spare / 2 * scale).rounded() / scale : 0)
        let place = NSRect(x: x, y: ((column.height - room.height) / 2 * scale).rounded() / scale, width: room.width, height: room.height)
        if place != frame { frame = place }
    }

    override func draw(in context: CGContext) {
        guard let cell, let ground = appearance else { return }
        nonisolated(unsafe) let (context, appearance) = (context, ground)
        let bounds = bounds, width = fits
        // The layers of a view are drawn on the main thread.
        MainActor.assumeIsolated {
            let previous = NSGraphicsContext.current
            defer { NSGraphicsContext.current = previous }
            NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: true)
            appearance.performAsCurrentDrawingAppearance { cell.draw(in: bounds, of: width) }
        }
    }

    override func action(forKey event: String) -> (any CAAction)? { NSNull() }
}
