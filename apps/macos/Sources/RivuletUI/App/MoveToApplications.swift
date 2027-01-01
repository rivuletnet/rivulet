import AppKit
import RivuletControl
import RivuletKit

/// Puts the app into Applications: it asks to when it was opened from its disk image or from
/// Downloads (`InstallPlace`), as Mac apps do, and when the disk image of a newer one is opened while
/// it runs. Finder refuses to replace an app that runs, and one in the menu bar always does.
@MainActor
enum MoveToApplications {
    private static var name: String { Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String ?? "Rivulet" }

    /// Whether the launch ends here: the moved app opens instead, or the user quits.
    static func run(_ place: InstallPlace = InstallPlace(bundle: Bundle.main.bundleURL)) -> Bool {
        guard place.mustMove else { return false }
        let moved = ask(L("将 %@ 移到“应用程序”文件夹", name), L("移动并打开"), TextTable.text(.message, "quit")) {
            quitOthers()
            try install(place, at: place.destination(name: name))
        }
        if !moved { NSApp.terminate(nil) }
        return true
    }

    /// From now on, offers the newer app on a disk image that is opened.
    static func watchForNewVersions() {
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didMountNotification, object: nil, queue: .main) { note in
            guard let volume = note.userInfo?[NSWorkspace.volumeURLUserInfoKey] as? URL, !UpdatePackage.holds(volume) else { return }
            let running = Bundle.main.bundleURL
            Task { @MainActor in
                let new = InstallPlace(bundle: volume.appending(path: running.lastPathComponent, directoryHint: .isDirectory))
                guard await Task.detached(operation: { new.updates(running) }).value else { return }
                // Not from this task: while a question asked in one is on the screen, no other
                // work of the main actor runs.
                RunLoop.main.perform {
                    MainActor.assumeIsolated {
                        _ = ask(L("更新 %@", name), L("更新"), L("以后")) { try install(new, at: running) }
                    }
                }
            }
        }
    }

    /// Asks until `action` works (true) or the user declines.
    private static func ask(_ question: String, _ yes: String, _ no: String, action: () throws -> Void) -> Bool {
        // Opening a menu bar app leaves Finder in front, and the polite `activate()` does not
        // change that: the question would sit there without a default button.
        DispatchQueue.main.async { NSApp.activate(ignoringOtherApps: true) }
        let alert = NSAlert()
        alert.messageText = question
        alert.addButton(withTitle: yes)
        alert.addButton(withTitle: no)
        while alert.runModal() == .alertFirstButtonReturn {
            do {
                try action()
                return true
            } catch {
                alert.alertStyle = .warning
                alert.informativeText = error.localizedDescription
            }
        }
        return false
    }

    /// Copies the app, opens the copy and ends this one.
    private static func install(_ place: InstallPlace, at destination: URL) throws {
        try place.copy(to: destination)
        // The downloaded file goes to the Trash; one on a disk image stays there.
        if let original = place.original, !place.readOnly(original) {
            try? FileManager.default.trashItem(at: original, resultingItemURL: nil)
        }
        NSWorkspace.shared.openApplication(at: destination, configuration: opening) { _, _ in
            Task { @MainActor in NSApp.terminate(nil) }
        }
    }

    /// Opens the app that took the place of this one, beside it.
    static func reopen(_ app: URL) async throws {
        _ = try await NSWorkspace.shared.openApplication(at: app, configuration: opening)
    }

    private static var opening: NSWorkspace.OpenConfiguration {
        let options = NSWorkspace.OpenConfiguration()
        options.createsNewApplicationInstance = true
        options.arguments = ["-openMainWindow", "YES"]
        return options
    }

    /// The copy already installed keeps running otherwise, beside the new one.
    private static func quitOthers() {
        let me = ProcessInfo.processInfo.processIdentifier
        let others = NSRunningApplication.runningApplications(withBundleIdentifier: Bundle.main.bundleIdentifier ?? "")
            .filter { $0.processIdentifier != me }
        others.forEach { $0.terminate() }
        let deadline = Date(timeIntervalSinceNow: 5)
        while others.contains(where: { !$0.isTerminated }), Date() < deadline {
            RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
        }
    }
}
