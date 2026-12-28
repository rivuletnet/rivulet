import RivuletKit
import Synchronization
import UIKit

/// Paired devices while the VPN is off: the kernel in the app answers, on the files the
/// extension reads.
struct EmbeddedLinks: OfflineLinks {
    private let app: UIApplication

    @MainActor init() { app = .shared }

    func answer(_ method: String, _ params: String) throws -> String {
        // It locks a file of the App Group for a moment now and then, and an app suspended
        // with such a lock is killed (0xdead10cc).
        let awake = Awake(app)
        defer { awake.end() }
        SharedPaths.keepLinksOutOfBackups()
        return offlineRequest(
            configPath: SharedPaths.config.path, stateDir: SharedPaths.state.path, cacheDir: SharedPaths.cache.path, method: method, paramsJson: params)
    }

    func profileNames() throws -> [String] { try Rivulet.profileNames(configPath: SharedPaths.config.path) }
}

/// Keeps the app from being suspended until ``end()``, or until the system gives no more time.
private final class Awake: Sendable {
    private let app: UIApplication
    /// Nil once ended.
    private let task = Mutex<UIBackgroundTaskIdentifier?>(.invalid)

    init(_ app: UIApplication) {
        self.app = app
        let id = app.beginBackgroundTask(withName: "link") { [weak self] in self?.end() }
        task.withLock { $0 = id }
    }

    func end() {
        let id = task.withLock { id in
            defer { id = nil }
            return id
        }
        if let id, id != .invalid { app.endBackgroundTask(id) }
    }
}
