import AppKit

/// The status item's right-click (and Control-click) menu: the common actions without the
/// popover. The state on top, device capture, the mode, each selector group's node as a submenu with its
/// latency (the popover's menus), the system service, what the menu bar shows, and the
/// windows.
@MainActor
enum StatusMenu {
    static func make(store: KernelStore, settings: AppSettings, actions: AppActions) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        let open = store.status.isOpen

        let state = RunState.of(store)
        var line = state.title
        if open, let mode = store.runtime?.mode { line += L(" · %@模式", Labels.mode(mode)) }
        if case .failed(let why) = state { line += " · \(why)" }
        let header = NSMenuItem(title: L("Rivulet：%@", line), action: nil, keyEquivalent: "")
        header.isEnabled = false
        menu.addItem(header)

        CaptureMenu.add(to: menu, store: store)
        if open, store.runtime != nil {
            menu.addItem(.sectionHeader(title: L("模式")))
            let current = store.runtime?.mode
            for mode in store.modes {
                let item = ClosureMenuItem(Labels.mode(mode)) { store.setMode(mode) }
                item.state = mode == current ? .on : .off
                menu.addItem(item)
            }
            let groups = store.groups
            if !groups.isEmpty {
                menu.addItem(.sectionHeader(title: TextTable.text(.objectKind, "node")))
                for g in groups {
                    menu.addItem(NodeMenus.submenu(g, store: store))
                }
            }
        }

        menu.addItem(.separator())
        if let service = store.service {
            let on = service.isOn
            let item = ClosureMenuItem(L("系统服务")) { service.set(!on) }
            let control = KernelControl.of(store, state)
            item.state = control == .connecting ? .mixed : on ? .on : .off
            item.isEnabled = control == .start || control == .stop
            item.toolTip = service.help
            menu.addItem(item)
        }
        let shown = NSMenuItem(title: L("菜单栏显示"), action: nil, keyEquivalent: "")
        let choices = NSMenu()
        for display in MenuBarDisplay.allCases {
            let item = ClosureMenuItem(display.title) { settings.menuBarDisplay = display }
            item.state = settings.menuBarDisplay == display ? .on : .off
            choices.addItem(item)
        }
        shown.submenu = choices
        menu.addItem(shown)

        menu.addItem(.separator())
        menu.addItem(ClosureMenuItem(L("打开 Rivulet")) { actions.openMainWindow() })
        menu.addItem(ClosureMenuItem(L("设置…")) { actions.openSettings() })
        menu.addItem(ClosureMenuItem(L("使用手册")) { NSWorkspace.shared.open(RivuletLanguage.current.manualURL) })
        menu.addItem(.separator())
        menu.addItem(ClosureMenuItem(TextTable.text(.message, "quit")) { actions.quit() })
        // Not while the kernel is stopped, starting, or not the app's to stop.
        if KernelControl.of(store, state) == .stop {
            menu.addItem(ClosureMenuItem(TextTable.text(.message, "quit_stop")) { actions.stopAndQuit() })
        }
        return menu
    }
}
