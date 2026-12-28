import Foundation

/// Settings that the app, the network extension and the Control Center switch all read,
/// kept in the App Group's defaults.
enum SharedDefaults {
    // Safe on every thread, as its documentation says.
    nonisolated(unsafe) static let store = SharedPaths.group.flatMap(UserDefaults.init(suiteName:)) ?? .standard

    /// Whether the extension posts a notification for each file Taildrop receives. On by
    /// default.
    static var notifyTaildrop: Bool {
        get { store.object(forKey: "notifyTaildrop") as? Bool ?? true }
        set { store.set(newValue, forKey: "notifyTaildrop") }
    }

    /// Whether the notifications under a switch are on (the keys of RivuletKit's
    /// `NotificationTopic`, which the extension and the app's settings share), `on` until
    /// the user sets it.
    static func notify(_ key: String, default on: Bool = true) -> Bool {
        store.object(forKey: key) as? Bool ?? on
    }

    static func setNotify(_ key: String, _ on: Bool) {
        store.set(on, forKey: key)
    }

    /// Whether the extension says so when another VPN takes over. On by default.
    static var notifySuperseded: Bool {
        get { notify("notifySuperseded") }
        set { setNotify("notifySuperseded", newValue) }
    }

    /// What the VPN does with Apple's push service; read when the VPN starts.
    static var applePush: ApplePush {
        get { ApplePush.read(store) }
        set { newValue.write(store) }
    }

    /// Whether the system keeps the VPN connected (connect on demand) once it was started,
    /// until it is stopped from the app or the Control Center switch. Off by default.
    static var onDemand: Bool {
        get { store.bool(forKey: "onDemand") }
        set { store.set(newValue, forKey: "onDemand") }
    }
}
