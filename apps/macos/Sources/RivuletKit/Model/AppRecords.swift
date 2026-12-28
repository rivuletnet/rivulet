#if os(macOS)
import Foundation

/// What the app and the system keep about it in the user's Library.
public enum AppRecords {
    static func places(library: URL, id: String) -> [URL] {
        ["Application Support/Rivulet", "Caches/\(id)", "HTTPStorages/\(id)", "HTTPStorages/\(id).binarycookies",
         "Preferences/\(id).plist", "Saved Application State/\(id).savedState", "WebKit/\(id)"]
            .map { library.appending(path: $0) }
    }

    /// The last thing the app does: whatever it saves after comes back.
    public static func remove() {
        guard let id = Bundle.main.bundleIdentifier else { return }
        UserDefaults.standard.removePersistentDomain(forName: id)
        CFPreferencesAppSynchronize(id as CFString)
        for place in places(library: .libraryDirectory, id: id) { try? FileManager.default.removeItem(at: place) }
    }
}
#endif
