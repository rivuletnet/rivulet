import AppKit
import RivuletControl
import RivuletUI
import SwiftUI

/// Walks through the app by hand from a terminal: lists what can be operated and works it
/// with real mouse and key events, and prints what each step changed on screen.
///
///   swift run rivulet-screenshots --walk <dir> [--socket <path> | --case fresh|stopped]
///
/// Commands are files `<dir>/<n>.in`, answered in `<dir>/<n>.out`; `help` lists them.
/// Nothing appears on the user's screen and nothing outside this process changes: windows
/// stay transparent and off the screen, menus are read instead of opened, and the
/// clipboard, file panels, links and the login item are stand-ins.
@MainActor
final class Walk {
    struct Item {
        let role: String
        let text: String
        let state: String
        /// On the screen, as accessibility reports it; `visible` is the part not scrolled away.
        let frame: NSRect
        let visible: NSRect
        let window: NSWindow
        let enabled: Bool

        var line: String {
            let at = window.convertPoint(fromScreen: NSPoint(x: frame.midX, y: frame.midY))
            let hidden = visible.isEmpty ? " (scrolled away)" : ""
            return "\(role) \"\(text)\"\(state.isEmpty ? "" : " = \(state)")\(enabled ? "" : " (disabled)") @\(Int(at.x)),\(Int(at.y)) "
                + "\(Int(frame.width))x\(Int(frame.height))\(hidden)"
        }
        /// What shows, without where: a step's changes are told in these.
        var face: String { "\(role) \"\(text)\"\(state.isEmpty ? "" : " = \(state)")\(enabled ? "" : " (disabled)")" }
    }

    let dir: URL
    let store: KernelStore
    let model: WindowModel
    let settings: AppSettings
    let window: NSWindow
    var insight: NSWindow?
    var items: [Item] = []

    /// The sample kernel's calls already told.
    private var sent = 0
    /// While filming: how long after a command its picture is taken.
    private var hurried: Double?
    /// Calls that only read, made whatever the step.
    private static let reads = [".get", ".list", ".status", ".info", ".history", ".minute", ".test", ".query", ".summary"]

    static var log: [String] = []
    static var tree = false
    static weak var key: NSWindow?
    static var menu: NSMenu?
    static var opened = false
    static var files: [URL] = []

    init(dir: URL, store: KernelStore) {
        self.dir = dir
        self.store = store
        settings = AppSettings(defaults: UserDefaults(suiteName: "rivulet-walk")!)
        model = WindowModel(store: store)
        window = MainWindowView.makeWindow(model: model, settings: settings)
        model.attach()
        model.presentInsight = { [weak self] in self?.showInsight() }
        store.openSettings = { [weak self] in self?.model.openSettings($0) }
        store.service?.onNeedsConfig = { [weak self] in
            self?.store.service?.firstRun.resume()
            self?.model.page = .overview
        }
        place(window)
    }

    func place(_ window: NSWindow) {
        window.setFrameOrigin(NSPoint(x: -5000, y: -5000))
        window.makeKeyAndOrderFront(nil)
    }

    func showInsight() {
        if insight == nil {
            model.insightDetached = true
            insight = InsightWorkspace.makeWindow(model)
        }
        place(insight!)
    }

    /// Runs the event loop: `RunLoop.run` alone leaves posted events in the queue.
    func pump(_ seconds: Double) {
        let end = Date().addingTimeInterval(seconds)
        while Date() < end {
            autoreleasepool {
                let next = min(end, Date().addingTimeInterval(0.02))
                if let event = NSApp.nextEvent(matching: .any, until: next, inMode: .default, dequeue: true) {
                    NSApp.sendEvent(event)
                }
                NSApp.updateWindows()
            }
        }
    }

    // MARK: - What is on screen

    /// The windows a person would see, the frontmost first.
    var windows: [NSWindow] {
        NSApp.windows.sorted { $0.orderedIndex < $1.orderedIndex }.filter { $0.isVisible && $0.contentView != nil && $0.frame.width > 20 }
            .filter { !String(describing: type(of: $0)).contains("StatusBar") }
    }

    func scan() -> [Item] {
        var found: [Item] = []
        for window in windows {
            var seen = Set<ObjectIdentifier>()
            walk(window, in: window, clip: window.frame, depth: 0, into: &found, seen: &seen)
        }
        return found
    }

    private func walk(_ element: NSObject, in window: NSWindow, clip: NSRect, depth: Int, into found: inout [Item], seen: inout Set<ObjectIdentifier>) {
        guard depth < 90, seen.insert(ObjectIdentifier(element)).inserted, !(element is NSWindow && depth > 0) else { return }
        let role = (Self.read(element, "AXRole") as? String ?? "").replacingOccurrences(of: "AX", with: "")
        let frame = (Self.read(element, "AXFrame") as? NSValue)?.rectValue ?? .zero
        let clip = role == "ScrollArea" ? clip.intersection(frame) : clip
        let text = ["AXDescription", "AXTitle"].map { Self.words(element, $0) }.first { !$0.isEmpty } ?? ""
        var state = Self.words(element, "AXValue")
        if Self.read(element, "AXSelected") as? Bool == true { state += state.isEmpty ? "selected" : " selected" }
        if Self.tree { Self.log.append(String(repeating: " ", count: depth) + "\(type(of: element)) \(role) \"\(text)\" = \(state) \(frame)") }
        let container = ["", "Group", "ScrollArea", "SplitGroup", "Window", "Toolbar", "List", "Outline", "Unknown", "LayoutArea", "Row", "Cell", "Column", "Table"]
            .contains(role)
        let shown = text.isEmpty ? Self.words(element, "AXHelp") : text
        if !container || !text.isEmpty, role != "ScrollBar", role != "Splitter", !(shown.isEmpty && state.isEmpty && role == "StaticText"),
           // Its choices are listed on their own.
           role != "RadioGroup",
           // A chart's marks, one per interval.
           !(role == "Unknown" && state.isEmpty) {
            found.append(Item(role: role, text: shown.replacingOccurrences(of: "\n", with: " / "), state: String(state.prefix(200)).replacingOccurrences(of: "\n", with: " / "), frame: frame, visible: frame.intersects(clip) ? frame.intersection(clip) : .zero,
                              window: window, enabled: Self.read(element, "AXEnabled") as? Bool ?? true))
        }
        for child in Self.read(element, "AXChildren") as? [NSObject] ?? [] {
            walk(child, in: window, clip: clip, depth: depth + 1, into: &found, seen: &seen)
        }
    }

    /// The way another process's request comes in. SwiftUI's nodes answer nothing else in full.
    private typealias Entry = @convention(c) (AnyObject, NSString) -> Unmanaged<AnyObject>?
    private static let entry = {
        unsafeBitCast(dlsym(dlopen(nil, RTLD_NOW), "NSAccessibilityEntryPointValueForAttribute"), to: Entry.self)
    }()

    static func read(_ element: NSObject, _ attribute: String) -> AnyObject? { entry(element, attribute as NSString)?.takeUnretainedValue() }

    static func words(_ element: NSObject, _ attribute: String) -> String {
        guard let value = read(element, attribute) else { return "" }
        return (value as? NSAttributedString)?.string ?? "\(value)"
    }

    static let operable: Set<String> = ["Button", "CheckBox", "RadioButton", "PopUpButton", "MenuButton", "TextField", "TextArea", "Slider",
                                        "Link", "Switch", "DisclosureTriangle", "ComboBox", "SearchField", "Incrementor", "Tab"]

    // MARK: - Working it

    func click(_ point: NSPoint, in window: NSWindow, count: Int = 1, right: Bool = false, flags: NSEvent.ModifierFlags = []) {
        let types: [NSEvent.EventType] = right ? [.rightMouseDown, .rightMouseUp] : [.leftMouseDown, .leftMouseUp]
        func post(_ type: NSEvent.EventType, _ n: Int) {
            if let event = NSEvent.mouseEvent(with: type, location: point, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                                              windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: n,
                                              pressure: type == types[0] ? 1 : 0) {
                NSApp.postEvent(event, atStart: false)
            }
        }
        if !right, !Self.isPopover(window) { window.makeKey() }
        post(.mouseMoved, 0)
        for n in 1...count { types.forEach { post($0, n) } }
    }

    func key(_ name: String) {
        var flags: NSEvent.ModifierFlags = []
        var parts = name.split(separator: "+").map(String.init)
        let last = parts.removeLast()
        for p in parts {
            switch p {
            case "cmd": flags.insert(.command)
            case "shift": flags.insert(.shift)
            case "opt": flags.insert(.option)
            default: flags.insert(.control)
            }
        }
        let special: [String: (UInt16, String)] = [
            "return": (36, "\r"), "tab": (48, "\t"), "space": (49, " "), "delete": (51, "\u{7f}"), "escape": (53, "\u{1b}"),
            "left": (123, "\u{f702}"), "right": (124, "\u{f703}"), "down": (125, "\u{f701}"), "up": (126, "\u{f700}"),
        ]
        let (code, text) = special[last] ?? (0, last)
        if (123...126).contains(code) { flags.formUnion([.numericPad, .function]) }
        send(key: text, code: code, flags: flags)
    }

    /// Types into the focused field, as the input method would; that one serves only the active app.
    func insert(_ text: String) -> Bool {
        guard let field = Self.key?.firstResponder as? NSTextView, field.isEditable else { return false }
        for c in text.isEmpty ? [""] : text.map(String.init) {
            field.insertText(c, replacementRange: field.selectedRange())
            pump(0.01)
        }
        return true
    }

    func send(key text: String, code: UInt16, flags: NSEvent.ModifierFlags) {
        if Self.key?.isVisible != true { (windows.first { $0.isSheet } ?? window).makeKey() }
        let popover = windows.first(where: Self.isPopover)
        let target = popover ?? Self.key ?? window
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            if let event = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                                            windowNumber: target.windowNumber, context: nil, characters: text,
                                            charactersIgnoringModifiers: text, isARepeat: false, keyCode: code) {
                // The app hands plain keys on only to a window that really is the key one.
                if popover != nil || flags.isDisjoint(with: [.command, .control]) {
                    if type == .keyUp || !target.performKeyEquivalent(with: event) { target.sendEvent(event) }
                } else { NSApp.postEvent(event, atStart: false) }
            }
        }
    }

    /// Taking the key window for itself closes a popover, which it does not do in the app.
    static func isPopover(_ window: NSWindow) -> Bool { String(describing: type(of: window)).contains("Popover") }

    /// An item by `#index` from the last list, or by its text: an exact one first.
    func find(_ what: String) -> Item? {
        if what.hasPrefix("#"), let i = Int(what.dropFirst()), items.indices.contains(i) { return items[i] }
        // Nothing under a sheet can be clicked.
        let all = scan(), now = all.contains { $0.window.isSheet } ? all.filter { $0.window.isSheet } : all
        let order: [(Item) -> Bool] = [
            { Self.operable.contains($0.role) && $0.text == what && !$0.visible.isEmpty }, { $0.text == what || $0.state == what },
            { Self.operable.contains($0.role) && $0.text.contains(what) && !$0.visible.isEmpty }, { $0.text.contains(what) || $0.state.contains(what) },
        ]
        for test in order { if let item = now.first(where: test) { return item } }
        return nil
    }

    func shoot(_ name: String) throws {
        StandIn.model = model
        defer { StandIn.model = nil }
        for (i, w) in windows.enumerated() {
            StandIn.model = w === window || w === insight ? model : nil
            try capture(w, to: dir.appending(path: windows.count == 1 ? "\(name).png" : "\(name)-\(i).png"))
        }
    }

    static let help = """
        ls [text]        what the front window offers; with `all` or a text, what every window shows
        click <item>     click the middle of an item: #index of the last ls, or its text
        dbl | right      the same with a double or right click
        at <x> <y>       click a point of the front window
        pick <title>     choose an item of the menu the last click opened; `a > b` in a submenu
        type <text>      type into the focused field;  key cmd+return  press a key
        fill <item>=<text>   click a field, select all, type
        scroll <x> <y> <dy>  scroll there
        size <w> <h>, look light|dark, shot <name>, wait <seconds>, wins, page <name>, insight <mode>
        files <path>...  what the next file panel answers;  paste <file>  what the clipboard holds
        close            closes the front window
        film <name> <n> <command> | <back>   pictures of what the command sets in motion, 24 ms apart
        pairing paired|expired|locked   how the sample kernel's pairing code ends
        """

    func run(_ line: String) throws -> String {
        let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
        let command = parts.first ?? "", rest = parts.count > 1 ? parts[1] : ""
        let before = scan()
        Self.log = []
        Self.opened = false
        var settle = 0.35
        switch command {
        case "help": return Self.help
        case "ls":
            items = before
            let front = windows.first
            return items.enumerated().filter { _, item in
                rest == "all" || item.window === front || !rest.isEmpty
            }.filter { _, item in
                rest == "all" || (rest.isEmpty ? Self.operable.contains(item.role) : item.line.contains(rest))
            }.map { "#\($0) \($1.line)" }.joined(separator: "\n")
        case "tree":
            Self.tree = true
            _ = scan()
            Self.tree = false
            return Self.log.joined(separator: "\n")
        case "wins":
            return "active \(NSApp.isActive)\n" + windows.map { "\(type(of: $0)) \"\($0.title)\" \($0.frame) key=\($0.isKeyWindow) sheet=\($0.isSheet)" }.joined(separator: "\n")
        case "click", "dbl", "right", "cmdclick", "shiftclick":
            guard let item = find(rest) else { return "no \(rest)" }
            guard !item.visible.isEmpty else { return "scrolled away: \(item.line)" }
            let p = item.window.convertPoint(fromScreen: NSPoint(x: item.visible.midX, y: item.visible.midY))
            Self.log.append("on \(item.line)")
            click(p, in: item.window, count: command == "dbl" ? 2 : 1, right: command == "right",
                  flags: command == "cmdclick" ? .command : command == "shiftclick" ? .shift : [])
        case "at":
            let n = rest.split(separator: " ").compactMap { Double($0) }
            guard n.count == 2, let front = windows.first else { return "at <x> <y>" }
            click(NSPoint(x: n[0], y: n[1]), in: front)
        case "hover":
            guard let item = find(rest) else { return "no \(rest)" }
            let p = item.window.convertPoint(fromScreen: NSPoint(x: item.visible.midX, y: item.visible.midY))
            if let e = NSEvent.mouseEvent(with: .mouseMoved, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                          windowNumber: item.window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0) {
                NSApp.postEvent(e, atStart: false)
            }
        case "pick":
            var menu = Self.menu
            let path = rest.components(separatedBy: " > ")
            for (i, title) in path.enumerated() {
                if let menu { Self.fill(menu) }
                guard let now = menu, let index = now.items.firstIndex(where: { $0.title == title }) ?? now.items.firstIndex(where: { $0.title.contains(title) })
                else { return "no \(title) in \(Self.describe(menu))" }
                if i == path.count - 1 { now.performActionForItem(at: index) } else { menu = now.items[index].submenu }
            }
        case "type":
            if !insert(rest) { return "nothing takes text" }
        case "fill":
            let pair = rest.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
            guard pair.count == 2, let item = find(pair[0]) else { return "no \(rest)" }
            Self.log.append("on \(item.line)")
            click(item.window.convertPoint(fromScreen: NSPoint(x: item.visible.midX, y: item.visible.midY)), in: item.window)
            pump(0.3)
            (Self.key?.firstResponder as? NSText)?.selectAll(nil)
            if !insert(pair[1]) { return "nothing takes text" }
        case "key": key(rest)
        case "scroll":
            let n = rest.split(separator: " ").compactMap { Double($0) }
            guard n.count == 3, let front = windows.first else { return "scroll <x> <y> <dy>" }
            // The nearest scroll view under the point; wheel events need a real pointer.
            var view = front.contentView?.superview?.hitTest(NSPoint(x: n[0], y: n[1]))
            var target = view?.enclosingScrollView
            while target == nil, let v = view { target = v.subviews.compactMap { $0 as? NSScrollView }.first; view = v.superview }
            guard let scroll = target else { return "nothing scrolls there" }
            var origin = scroll.contentView.bounds.origin
            let most = max(0, (scroll.documentView?.frame.height ?? 0) - scroll.contentView.bounds.height)
            origin.y = min(most, max(0, origin.y - n[2]))
            scroll.contentView.scroll(to: origin)
            scroll.reflectScrolledClipView(scroll.contentView)
            Self.log.append("scrolled to \(Int(origin.y)) of \(Int(most))")
        case "drag":
            // drag <row> <above row>: what the list is told of a drag, which needs a real pointer.
            let n = rest.split(separator: " ").compactMap { Int($0) }
            func table(_ view: NSView?) -> NSTableView? { (view as? NSTableView) ?? view?.subviews.lazy.compactMap { table($0) }.first }
            guard n.count == 2, let table = table(window.contentView) else { return "drag <row> <above row>" }
            return DraggedRow(table: table).drop(from: n[0] - 1, above: n[1] - 1)
        case "size":
            let n = rest.split(separator: " ").compactMap { Double($0) }
            guard n.count == 2 else { return "size <w> <h>" }
            let main = windows.first { $0 === window || $0 === insight } ?? window
            main.setContentSize(NSSize(width: n[0], height: n[1]))
            Self.log.append("size \(main.contentLayoutRect.size) content \(main.contentView?.frame.size ?? .zero)")
        case "look": NSApp.appearance = NSAppearance(named: rest == "dark" ? .darkAqua : .aqua)
        case "shot":
            try shoot(rest)
            return windows.enumerated().map { "\($0) \($1.title) \($1.frame.size)" }.joined(separator: "\n")
        case "film":
            // film <name> <pictures> <command> | <command that sets it back>
            let parts = rest.split(separator: " ", maxSplits: 2).map(String.init)
            guard parts.count == 3, let count = Int(parts[1]) else { return "film <name> <pictures> <command> | <back>" }
            let steps = parts[2].components(separatedBy: " | ")
            // A picture takes longer than a frame: each is of a run of its own, a little later than the last.
            for i in 0..<count {
                hurried = 0.012 + Double(i) * 0.024
                let answer = try run(steps[0])
                if answer.hasPrefix("no ") { hurried = nil; return answer }
                try capture(window, to: dir.appending(path: String(format: "%@-%02d.png", parts[0], i)))
                hurried = nil
                pump(0.4)
                for back in steps.dropFirst() { _ = try run(back) }
            }
            return "\(count) pictures"
        case "wait": settle = Double(rest) ?? 1
        case "page": if let page = Page(rawValue: rest) { model.page = page }
        case "insight":
            model.page = .insight
            if let mode = InsightMode(rawValue: rest) { model.insightMode = mode }
        case "files": Self.files = rest.split(separator: " ").map { URL(fileURLWithPath: String($0)) }
        case "paste":
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString((try? String(contentsOfFile: rest, encoding: .utf8)) ?? rest, forType: .string)
        case "clipboard": return NSPasteboard.general.string(forType: .string) ?? "empty"
        case "close":
            guard let front = windows.first(where: { !Self.isPopover($0) }), windows.count > 1 else { return "only the main window" }
            front.performClose(nil)
            if front === insight { insight = nil; model.insightDetached = false }
        case "popover": showPopover()
        case "pairing":
            guard let sample = store.connection as? SampleKernel else { return "only with the sample kernel" }
            let state = LinkPairingState(rawValue: rest)
            sample.endPairing(state, by: state == .paired ? SampleKernel.newPhone() : nil)
        default: return "unknown: \(command)"
        }
        pump(hurried ?? settle)
        // Reading what changed would take the time of several frames.
        if hurried != nil { return "" }
        if Self.opened { Self.log.append("menu: \(Self.describe(Self.menu))") }
        if let sample = store.connection as? SampleKernel {
            let asked = sample.sent.dropFirst(sent).filter { !Self.reads.contains(where: $0.method.hasSuffix) && !$0.method.hasPrefix("insight.") }
            sent = sample.sent.count
            Self.log += asked.map { "called \($0.method) \($0.params.prefix(200))" }
        }
        return (Self.log + changes(from: before, to: scan())).joined(separator: "\n")
    }

    var panel: NSWindow?
    func showPopover() {
        let actions = AppActions(
            openMainWindow: { Self.log.append("open main window") }, openSettings: { [weak self] in Self.log.append("open settings"); self?.model.openSettings() },
            openURL: { Self.log.append("open \($0)") }, openPage: { [weak self] in Self.log.append("open page \($0)"); self?.model.page = $0 },
            quit: { Self.log.append("quit") }, stopAndQuit: { Self.log.append("stop and quit") })
        let host = NSHostingController(rootView: PopoverView(store: store, actions: actions))
        let panel = NSWindow(contentViewController: host)
        panel.styleMask = [.borderless]
        panel.isReleasedWhenClosed = false
        self.panel = panel
        store.setDemand("popover", true)
        place(panel)
    }

    private func changes(from old: [Item], to new: [Item]) -> [String] {
        let diff = new.map(\.face).difference(from: old.map(\.face))
        let lines = diff.map { change in
            switch change {
            case .insert(_, let face, _): "+ \(face)"
            case .remove(_, let face, _): "- \(face)"
            }
        }
        if lines.isEmpty { return ["nothing changed"] }
        // Another page: what it shows is enough.
        let added = lines.filter { $0.hasPrefix("+") }
        let told = lines.count > 40 && added.count < lines.count ? ["(- \(lines.count - added.count) gone)"] + added : lines
        return told.count > 30 ? told.prefix(28) + ["… \(told.count - 28) more"] : told
    }

    /// As when it opens: many are filled only then.
    static func fill(_ menu: NSMenu) {
        if menu.items.isEmpty { menu.delegate?.menuNeedsUpdate?(menu) }
        if menu.items.isEmpty { menu.delegate?.menuWillOpen?(menu) }
        menu.update()
    }

    static func describe(_ menu: NSMenu?) -> String {
        guard let menu else { return "no menu" }
        fill(menu)
        return menu.items.map { item in
            if item.isSeparatorItem { return "—" }
            let mark = item.state == .on ? "✓" : item.state == .mixed ? "-" : ""
            return mark + item.title + (item.isEnabled ? "" : " (disabled)") + (item.hasSubmenu ? " ▸" : "")
        }.joined(separator: " | ")
    }

    func serve() {
        // SwiftUI describes its views only once something asks for accessibility.
        NSApp.perform(NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber, with: "AXEnhancedUserInterface")
        window.makeKeyAndOrderFront(nil)
        pump(1.5)
        var n = 1
        while true {
            let file = dir.appending(path: "\(n).in")
            guard let line = try? String(contentsOf: file, encoding: .utf8) else {
                pump(0.05)
                continue
            }
            let command = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if command == "quit" { return }
            var answer: String
            do { answer = try run(command) } catch { answer = "failed: \(error)" }
            if answer.isEmpty { answer = "ok" }
            try? answer.write(to: dir.appending(path: "\(n).out"), atomically: true, encoding: .utf8)
            n += 1
        }
    }
}

/// A row on its way through a list.
@MainActor private final class DraggedRow: NSObject, @MainActor NSDraggingInfo {
    let table: NSTableView
    let draggingPasteboard = NSPasteboard(name: .init("rivulet-walk-drag"))
    var draggingLocation = NSPoint.zero
    var draggingFormation = NSDraggingFormation.default
    var animatesToDestination = false
    var numberOfValidItemsForDrop = 1
    var draggingDestinationWindow: NSWindow? { table.window }
    var draggingSourceOperationMask: NSDragOperation { [.move, .copy, .generic] }
    var draggedImageLocation: NSPoint { draggingLocation }
    var draggedImage: NSImage? { nil }
    var draggingSource: Any? { table }
    var draggingSequenceNumber: Int { 1 }
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }

    init(table: NSTableView) { self.table = table }

    func slideDraggedImage(to point: NSPoint) {}
    func resetSpringLoading() {}
    func enumerateDraggingItems(options: NSDraggingItemEnumerationOptions, for view: NSView?, classes: [AnyClass],
                                searchOptions: [NSPasteboard.ReadingOptionKey: Any], using block: @escaping (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void) {}

    func drop(from: Int, above: Int) -> String {
        draggingPasteboard.clearContents()
        let rect = table.rect(ofRow: above)
        draggingLocation = table.convert(NSPoint(x: rect.midX, y: rect.minY), to: nil)
        if let outline = table as? NSOutlineView, let source = outline.dataSource {
            guard let item = outline.item(atRow: from), let writer = source.outlineView?(outline, pasteboardWriterForItem: item) else { return "that row stays" }
            draggingPasteboard.writeObjects([writer])
            let session = NSDraggingSession()
            source.outlineView?(outline, draggingSession: session, willBeginAt: draggingLocation, forItems: [item])
            defer { source.outlineView?(outline, draggingSession: session, endedAt: draggingLocation, operation: .move) }
            let can = source.outlineView?(outline, validateDrop: self, proposedItem: nil, proposedChildIndex: above) ?? []
            return "\(type(of: table)) \(can.rawValue) \(source.outlineView?(outline, acceptDrop: self, item: nil, childIndex: above) ?? false)"
        }
        guard let source = table.dataSource, let writer = source.tableView?(table, pasteboardWriterForRow: from) else { return "that row stays" }
        draggingPasteboard.writeObjects([writer])
        let can = source.tableView?(table, validateDrop: self, proposedRow: above, proposedDropOperation: .above) ?? []
        return "\(type(of: table)) \(can.rawValue) \(source.tableView?(table, acceptDrop: self, row: above, dropOperation: .above) ?? false)"
    }
}

// MARK: - Stand-ins for what lies outside this process

/// Keeps the walk off the user's screen, clipboard, files, browser and login items.
@MainActor
func isolateWalk() {
    func replace(_ type: AnyClass, _ selector: String, _ block: Any, meta: Bool = false) {
        let s = NSSelectorFromString(selector)
        guard let method = meta ? class_getClassMethod(type, s) : class_getInstanceMethod(type, s) else { return print("no \(type) \(selector)") }
        method_setImplementation(method, imp_implementationWithBlock(block))
    }
    unclampWindows()

    // As with 减弱动态效果 in the system's settings.
    if CommandLine.arguments.contains("--still") {
        let still: @convention(block) (AnyObject) -> Bool = { _ in true }
        replace(NSWorkspace.self, "accessibilityDisplayShouldReduceMotion", still)
    }

    // Every window of this process stays transparent, sheets, menus and popovers too.
    typealias SetAlpha = @convention(c) (NSWindow, Selector, CGFloat) -> Void
    let alpha = NSSelectorFromString("setAlphaValue:")
    let setAlpha = unsafeBitCast(class_getMethodImplementation(NSWindow.self, alpha), to: SetAlpha.self)
    let clear: @convention(block) (NSWindow, CGFloat) -> Void = { window, _ in setAlpha(window, alpha, 0) }
    replace(NSWindow.self, "setAlphaValue:", clear)
    typealias Order = @convention(c) (NSWindow, Selector, Int, Int) -> Void
    let order = NSSelectorFromString("orderWindow:relativeTo:")
    let orderWindow = unsafeBitCast(class_getMethodImplementation(NSWindow.self, order), to: Order.self)
    let hidden: @convention(block) (NSWindow, Int, Int) -> Void = { window, place, other in
        setAlpha(window, alpha, 0)
        orderWindow(window, order, place, other)
    }
    replace(NSWindow.self, "orderWindow:relativeTo:", hidden)

    // Never in front of what the user is doing.
    let nothing: @convention(block) (AnyObject) -> Void = { _ in }
    let nothing1: @convention(block) (AnyObject, Bool) -> Void = { _, _ in }
    replace(NSApplication.self, "activate", nothing)
    replace(NSApplication.self, "activateIgnoringOtherApps:", nothing1)

    // The app never is active, so it keeps its own account of the key window.
    let yes: @convention(block) (AnyObject) -> Bool = { _ in true }
    replace(NSApplication.self, "isActive", yes)
    let isKey: @convention(block) (NSWindow) -> Bool = { window in MainActor.assumeIsolated { Walk.key === window } }
    replace(NSWindow.self, "isKeyWindow", isKey)
    let keyWindow: @convention(block) (AnyObject) -> NSWindow? = { _ in MainActor.assumeIsolated { Walk.key } }
    replace(NSApplication.self, "keyWindow", keyWindow)
    let makeKey: @convention(block) (NSWindow) -> Void = { window in
        MainActor.assumeIsolated {
            guard window.canBecomeKey, Walk.key !== window else { return }
            let last = Walk.key
            Walk.key = window
            last?.resignKey()
            window.becomeKey()
        }
    }
    replace(NSWindow.self, "makeKeyWindow", makeKey)

    // Menus are read, not opened.
    let read: @MainActor (NSMenu) -> Void = { menu in
        Walk.menu = menu
        Walk.fill(menu)
        Walk.opened = true
    }
    let popUp: @convention(block) (NSMenu, NSMenuItem?, NSPoint, NSView?) -> Bool = { menu, _, _, _ in
        MainActor.assumeIsolated { read(menu) }
        return true
    }
    replace(NSMenu.self, "popUpMenuPositioningItem:atLocation:inView:", popUp)
    // What the public calls and SwiftUI's own menus come down to.
    let own: @convention(block) (NSMenu) -> Void = { menu in MainActor.assumeIsolated { read(menu) } }
    for selector in ["_popUpContextMenu:withContext:forView:withFont:completionBlock:", "_popUpContextMenu:withEvent:forView:withFont:completionBlock:",
                     "_popUpContextMenu:withContext:forView:withFont:", "_popUpContextMenu:withEvent:forView:withFont:",
                     "_popUpMenuPositioningItem:atLocation:inView:completionBlock:", "_popUpMenuRelativeToRect:inView:preferredEdge:flags:options:",
                     "_popUpMenuRelativeToRect:inView:width:flags:selectedItemIndexProvider:",
                     "_popUpMenuAtLocation:view:selectedItemIndexProvider:minimumWidth:font:flags:options:"] {
        replace(NSMenu.self, selector, own)
    }
    let given: @convention(block) (AnyObject, NSMenu) -> Void = { _, menu in MainActor.assumeIsolated { read(menu) } }
    for selector in ["_popUpContextMenu:withContext:forView:completionBlock:", "_popUpContextMenu:withEvent:forView:completionBlock:"] {
        replace(NSMenu.self, selector, given, meta: true)
    }
    let context: @convention(block) (AnyObject, NSMenu, NSEvent, NSView) -> Void = { _, menu, _, _ in MainActor.assumeIsolated { read(menu) } }
    replace(NSMenu.self, "popUpContextMenu:withEvent:forView:", context, meta: true)
    // What SwiftUI's menus and pop-up buttons are; tracking one would hold the loop.
    let track: @convention(block) (NSPopUpButtonCell, NSEvent, NSRect, NSView, Bool) -> Bool = { cell, _, _, view, _ in
        MainActor.assumeIsolated {
            NotificationCenter.default.post(name: NSPopUpButtonCell.willPopUpNotification, object: cell)
            if let menu = cell.menu, let owner = menu.delegate as? NSObject {
                let show = NSSelectorFromString("popUpButtonCell:willShowMenu:")
                if owner.responds(to: show) { owner.perform(show, with: cell, with: menu) }
            }
            if let menu = cell.menu ?? (view as? NSPopUpButton)?.menu { read(menu) }
        }
        return true
    }
    replace(NSPopUpButtonCell.self, "trackMouse:inRect:ofView:untilMouseUp:", track)

    let board = NSPasteboard(name: NSPasteboard.Name("rivulet-walk"))
    let general: @convention(block) (AnyObject) -> NSPasteboard = { _ in board }
    replace(NSPasteboard.self, "generalPasteboard", general, meta: true)

    // File panels answer with `files`, or as cancelled.
    let answer: @MainActor (NSSavePanel) -> NSApplication.ModalResponse = { panel in
        Walk.log.append("file panel \(panel is NSOpenPanel ? "open" : "save"): \(Walk.files.map(\.path))")
        return Walk.files.isEmpty ? .cancel : .OK
    }
    let runModal: @convention(block) (NSSavePanel) -> Int = { panel in MainActor.assumeIsolated { answer(panel).rawValue } }
    let sheet: @convention(block) (NSSavePanel, NSWindow, @escaping (NSApplication.ModalResponse) -> Void) -> Void = { panel, _, done in
        MainActor.assumeIsolated { done(answer(panel)) }
    }
    let begin: @convention(block) (NSSavePanel, @escaping (NSApplication.ModalResponse) -> Void) -> Void = { panel, done in
        MainActor.assumeIsolated { done(answer(panel)) }
    }
    for type in [NSSavePanel.self, NSOpenPanel.self] {
        replace(type, "runModal", runModal)
        replace(type, "beginSheetModalForWindow:completionHandler:", sheet)
        replace(type, "beginWithCompletionHandler:", begin)
        let url: @convention(block) (NSSavePanel) -> NSURL? = { _ in MainActor.assumeIsolated { Walk.files.first as NSURL? } }
        replace(type, "URL", url)
    }
    let urls: @convention(block) (NSOpenPanel) -> NSArray = { _ in MainActor.assumeIsolated { Walk.files } as NSArray }
    replace(NSOpenPanel.self, "URLs", urls)

    let open: @convention(block) (AnyObject, NSURL) -> Bool = { _, url in
        let what = "open \(url)"
        MainActor.assumeIsolated { Walk.log.append(what) }
        return true
    }
    replace(NSWorkspace.self, "openURL:", open)
    let openWith: @convention(block) (AnyObject, NSURL, AnyObject, AnyObject?) -> Void = { _, url, _, _ in
        let what = "open \(url)"
        DispatchQueue.main.async { Walk.log.append(what) }
    }
    replace(NSWorkspace.self, "openURL:configuration:completionHandler:", openWith)
    let reveal: @convention(block) (AnyObject, NSArray) -> Void = { _, urls in
        let what = "reveal \(urls)"
        MainActor.assumeIsolated { Walk.log.append(what) }
    }
    replace(NSWorkspace.self, "activateFileViewerSelectingURLs:", reveal)
    if let login: AnyClass = NSClassFromString("SMAppService") {
        let register: @convention(block) (AnyObject, AnyObject?) -> Bool = { _, _ in MainActor.assumeIsolated { Walk.log.append("login item") }; return true }
        replace(login, "registerAndReturnError:", register)
        replace(login, "unregisterAndReturnError:", register)
        let settings: @convention(block) (AnyObject) -> Void = { _ in MainActor.assumeIsolated { Walk.log.append("open login items") } }
        replace(login, "openSystemSettingsLoginItems", settings, meta: true)
    }
}

/// The service as a first use (`fresh`), a stopped one (`stopped`) or a running one finds it.
/// `--kernel` names the kernel behind the bundle; administrator commands go to `<walk dir>/admin.sh`.
@MainActor
func walkService(_ kind: String, store: KernelStore, dir: URL, kernel: String?, example: String) -> ServiceController {
    let config = dir.appending(path: "system/config.jsonc").path, existing = dir.appending(path: "home/config.jsonc").path
    let fresh = kind == "fresh", installed = dir.appending(path: "installed").path
    var env = ServiceEnvironment(
        bundledKernel: kernel ?? "/Applications/Rivulet.app/Contents/Helpers/rivulet", bundledBuild: nil,
        cliServiceInstalled: { kind == "running" || FileManager.default.fileExists(atPath: installed) }, signingProblem: nil,
        systemConfigExists: { !fresh || FileManager.default.fileExists(atPath: config) },
        existingConfig: { FileManager.default.fileExists(atPath: existing) ? existing : nil }, example: example,
        check: { path in kernel.flatMap { ServiceEnvironment.runCheck(kernel: $0, config: path) } })
    env.useSMAppService = false
    env.command = .preview(in: dir, kernel: kernel ?? "/usr/bin/true")
    let service = ServiceController(
        registry: PreviewDaemonRegistry(status: .notRegistered), admin: WalkAdmin(script: dir.appending(path: "admin.sh")), env: env)
    service.standbySetter = { [weak store] on in
        guard let store else { return on }
        return try await store.connection.call(Methods.standbySet, Standby(standby: on)).standby
    }
    return service
}

extension CommandLink.Places {
    /// A search path of its own under `dir`.
    static func preview(in dir: URL, kernel: String) -> Self {
        var places = Self(kernel: kernel)
        places.link = dir.appending(path: "local/bin/rivulet").path
        places.pointer = dir.appending(path: "library/Rivulet/rivulet").path
        places.others = [dir.appending(path: "homebrew/bin").path]
        return places
    }
}

struct WalkAdmin: AdminRunner {
    let script: URL

    func run(_ command: String, to purpose: String) -> Result<Void, ServiceError> {
        Walk.log.append("admin: \(command)")
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/bash")
        p.arguments = [script.path, command]
        do { try p.run() } catch { return .failure(ServiceError(error.localizedDescription)) }
        p.waitUntilExit()
        return p.terminationStatus == 0 ? .success(()) : .failure(ServiceError("exit \(p.terminationStatus)"))
    }
}
