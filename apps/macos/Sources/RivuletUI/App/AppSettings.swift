import Foundation
import Observation
import RivuletControl
import Security
import ServiceManagement

/// The app's own settings, kept in user defaults. A launch argument such as
/// `-socketPath /path/control.sock` overrides one for that run (the argument domain).
@MainActor @Observable
public final class AppSettings {
    enum Key {
        static let socketPath = "socketPath"
        /// The old on/off for the speed, read once when ``menuBarDisplay`` was never set.
        static let speedInMenuBar = "showSpeedInMenuBar"
        static let menuBarDisplay = "menuBarDisplay"
        static let taildropSave = "taildropSave"
        static let taildropFolder = "taildropFolder"
    }

    @ObservationIgnored private let defaults: UserDefaults

    public var language: String {
        didSet { defaults.set(language, forKey: RivuletLanguage.defaultsKey) }
    }

    public var socketPath: String {
        didSet { defaults.set(socketPath, forKey: Key.socketPath) }
    }
    /// The icon, the speed, or both in the menu bar.
    public var menuBarDisplay: MenuBarDisplay {
        didSet { defaults.set(menuBarDisplay.rawValue, forKey: Key.menuBarDisplay) }
    }
    public var speedInMenuBar: Bool { menuBarDisplay.showsSpeed }
    /// The topics whose notifications are on; at first all but what only tells why.
    public private(set) var notifying: Set<NotificationTopic>

    public func notifies(_ topic: NotificationTopic) -> Bool { notifying.contains(topic) }

    public func setNotifies(_ topic: NotificationTopic, _ on: Bool) {
        if on { notifying.insert(topic) } else { notifying.remove(topic) }
        defaults.set(on, forKey: topic.defaultsKey)
        notifiesChanged?(topic)
    }
    /// Called after the switch of a topic changed.
    @ObservationIgnored var notifiesChanged: ((NotificationTopic) -> Void)?

    /// Save files sent to this device (Taildrop) into ``taildropFolder``; off leaves them
    /// in the kernel's inbox.
    public var taildropSave: Bool {
        didSet { defaults.set(taildropSave, forKey: Key.taildropSave) }
    }
    /// Where received files go; empty means the Downloads folder.
    public var taildropFolder: String {
        didSet { defaults.set(taildropFolder, forKey: Key.taildropFolder) }
    }

    /// The folder received files go to now, or nil when they are not saved.
    public var receivedFilesFolder: URL? {
        guard taildropSave else { return nil }
        return taildropFolder.isEmpty ? Taildrop.downloads : URL(fileURLWithPath: taildropFolder, isDirectory: true)
    }

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        language = defaults.string(forKey: RivuletLanguage.defaultsKey)
            .flatMap(RivuletLanguage.init(rawValue:))?.rawValue ?? RivuletLanguage.system
        defaults.register(defaults: [
            Key.speedInMenuBar: true, Key.taildropSave: true,
        ].merging(NotificationTopic.allCases.map { ($0.defaultsKey, $0.onByDefault) }) { a, _ in a })
        socketPath = defaults.string(forKey: Key.socketPath) ?? ""
        menuBarDisplay = defaults.string(forKey: Key.menuBarDisplay).flatMap(MenuBarDisplay.init(rawValue:))
            ?? (defaults.bool(forKey: Key.speedInMenuBar) ? .iconAndSpeed : .icon)
        notifying = Set(NotificationTopic.allCases.filter { defaults.bool(forKey: $0.defaultsKey) })
        taildropSave = defaults.bool(forKey: Key.taildropSave)
        taildropFolder = defaults.string(forKey: Key.taildropFolder) ?? ""
    }

    /// Where the app looks for the kernel, read on every connection attempt.
    public nonisolated static func socketCandidates() -> [String] {
        var env = ProcessInfo.processInfo.environment
        if env["TMPDIR"] == nil { env["TMPDIR"] = NSTemporaryDirectory() }
        return SocketLocator.candidates(override: UserDefaults.standard.string(forKey: Key.socketPath), environment: env)
    }
}
