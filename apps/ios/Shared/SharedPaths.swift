import Foundation

/// Where the app and the network extension meet: the App Group container both can read
/// and write. The extension runs the kernel on the configuration here, and its control
/// socket is here for the app to connect to.
enum SharedPaths {
    /// The App Group, from the `RivuletAppGroup` key of Info.plist (`group.<bundle id>`).
    static var group: String? {
        Bundle.main.object(forInfoDictionaryKey: "RivuletAppGroup") as? String
    }

    /// The container, or nil when the App Group is missing (an unsigned Simulator build
    /// without the entitlement gets a private directory instead, see ``root``).
    static var container: URL? {
        group.flatMap { FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: $0) }
    }

    /// The container, or the app's own Application Support where there is none.
    /// Asking for it goes to another process, and it does not move while this one runs.
    static let root: URL = container
        ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appending(path: "Rivulet")

    /// The configuration the kernel runs; its directory is the base of relative paths.
    static var config: URL { root.appending(path: "config/config.jsonc") }
    static var state: URL { root.appending(path: "state") }
    static var cache: URL { root.appending(path: "Library/Caches/rivulet") }
    /// This device's key and what it is paired with (`link` in the kernel's state directory).
    static var links: URL { state.appending(path: "link") }
    /// A backup restored on another device would have two devices with one key, so ``links``
    /// is in none. Called by whoever starts the kernel, before it writes there.
    static func keepLinksOutOfBackups() {
        var dir = links
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? dir.setResourceValues(values)
    }
    /// The control socket's directory. Short, because the whole socket path must fit in
    /// about 100 bytes and the container's path takes about 85.
    static var runtime: URL { root.appending(path: "r") }
    /// Why the extension last failed to start, for the app to show; removed once shown.
    static var lastError: URL { root.appending(path: "state/last-error.json") }
    /// The control socket inside ``runtime``, named as the kernel names it.
    static var socket: URL { runtime.appending(path: "control.sock") }
}
