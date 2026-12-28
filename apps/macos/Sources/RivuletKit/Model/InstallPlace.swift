#if os(macOS)
import Foundation
import RivuletControl
import Security

/// Whether the app runs from where it can stay.
///
/// Opened on its disk image or in Downloads, macOS runs a downloaded app from a hidden read-only
/// copy whose path changes with every launch. The service it installs would belong to an app that
/// is gone at the next restart, and the root kernel may not read Downloads, Desktop and
/// Documents to take a new kernel from them. So the app moves to Applications first.
public struct InstallPlace: Sendable {
    /// The bundle that runs.
    public var bundle: URL
    public var home = URL(fileURLWithPath: NSHomeDirectory())
    public var applications = URL(fileURLWithPath: "/Applications")
    public var readOnly: @Sendable (URL) -> Bool = {
        (try? $0.resourceValues(forKeys: [.volumeIsReadOnlyKey]))?.volumeIsReadOnly ?? false
    }

    public init(bundle: URL) { self.bundle = bundle }

    /// Whether the app has to move before it does anything.
    public var mustMove: Bool {
        guard bundle.pathExtension == "app" else { return false }
        let path = bundle.path
        if path.contains("/AppTranslocation/") || readOnly(bundle) { return true }
        return ["Downloads", "Desktop", "Documents"].contains { path.hasPrefix(home.path + "/\($0)/") }
    }

    /// Where it goes, under the app's own name whatever the file is called (`Rivulet 2.app`).
    public func destination(name: String) -> URL {
        folder.appending(path: name + ".app", directoryHint: .isDirectory)
    }

    /// The Applications folder, or the user's own when only an administrator can write there.
    var folder: URL {
        FileManager.default.isWritableFile(atPath: applications.path) ? applications : home.appending(path: "Applications")
    }

    /// Whether the app here is a later build of the one at `running`, signed by the same people: the
    /// new version's disk image opened while the old one runs. An ad hoc build is only ever
    /// itself, so nothing unsigned passes for a new version.
    public func updates(_ running: URL) -> Bool {
        guard let new = Self.info(bundle, "CFBundleVersion"), let old = Self.info(running, "CFBundleVersion"),
            new.compare(old, options: .numeric) == .orderedDescending
        else { return false }
        var here: SecStaticCode?, requirement: SecRequirement?
        guard SecStaticCodeCreateWithPath(running as CFURL, [], &here) == errSecSuccess, let here,
            SecCodeCopyDesignatedRequirement(here, [], &requirement) == errSecSuccess, let requirement
        else { return false }
        return signed(as: requirement)
    }

    /// Whether the app here may take the place of the one at `running` as `release`, whose signed
    /// manifest its disk image was verified against. That is enough where nobody signed the running
    /// app; one that a team signed gives way to that team's only.
    func replaces(_ running: URL, as release: AppRelease, team: (URL) -> String? = Self.team) -> Bool {
        guard let id = Self.info(running, "CFBundleIdentifier"), Self.info(bundle, "CFBundleIdentifier") == id,
            let old = Self.info(running, "CFBundleShortVersionString"), Self.info(bundle, "CFBundleShortVersionString") == release.version,
            release.version.compare(old, options: .numeric) == .orderedDescending
        else { return false }
        guard let team = team(running) else { return signed() }
        var requirement: SecRequirement?
        let text = "anchor apple generic and certificate leaf[subject.OU] = \"\(team)\""
        guard SecRequirementCreateWithString(text as CFString, [], &requirement) == errSecSuccess, let requirement else { return false }
        return signed(as: requirement)
    }

    /// The team that signed the app; nil for an ad hoc build.
    static func team(_ app: URL) -> String? {
        var code: SecStaticCode?, info: CFDictionary?
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
            SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess
        else { return nil }
        return (info as? [CFString: Any])?[kSecCodeInfoTeamIdentifier] as? String
    }

    /// Whether everything in the app here is as it was signed and meets `requirement`.
    private func signed(as requirement: SecRequirement? = nil) -> Bool {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(bundle as CFURL, [], &code) == errSecSuccess, let code else { return false }
        let all = SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate)
        return SecStaticCodeCheckValidity(code, all, requirement) == errSecSuccess
    }

    private static func info(_ app: URL, _ key: String) -> String? {
        NSDictionary(contentsOf: app.appending(path: "Contents/Info.plist"))?[key] as? String
    }

    /// Copies the app to `destination`, over the one there, which stays until the copy is whole.
    ///
    /// The copy loses the mark of a download: the user has just opened this very app past
    /// Gatekeeper, and with the mark macOS would run the copy from a hidden path again. `check` sees the
    /// whole copy before it takes the place.
    public func copy(to destination: URL, check: (URL) throws -> Void = { _ in }) throws {
        let files = FileManager.default
        let folder = destination.deletingLastPathComponent()
        try files.createDirectory(at: folder, withIntermediateDirectories: true)
        let new = folder.appending(path: ".\(destination.lastPathComponent).\(ProcessInfo.processInfo.processIdentifier)")
        try? files.removeItem(at: new)
        defer { try? files.removeItem(at: new) }
        try files.copyItem(at: bundle, to: new)
        Self.clearQuarantine(new)
        try check(new)
        if files.fileExists(atPath: destination.path) {
            _ = try files.replaceItemAt(destination, withItemAt: new)
        } else {
            try files.moveItem(at: new, to: destination)
        }
    }

    static func clearQuarantine(_ root: URL) {
        let inside = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil)?.compactMap { $0 as? URL } ?? []
        for file in [root] + inside { removexattr(file.path, "com.apple.quarantine", XATTR_NOFOLLOW) }
    }

    /// The file the user opened, when macOS runs a hidden copy of it; nil when it cannot be told.
    public var original: URL? {
        guard bundle.path.contains("/AppTranslocation/") else { return bundle }
        typealias Original = @convention(c) (CFURL, UnsafeMutablePointer<Unmanaged<CFError>?>?) -> Unmanaged<CFURL>?
        guard let security = dlopen("/System/Library/Frameworks/Security.framework/Security", RTLD_LAZY),
            let symbol = dlsym(security, "SecTranslocateCreateOriginalPathForURL")
        else { return nil }
        return unsafeBitCast(symbol, to: Original.self)(bundle as CFURL, nil)?.takeRetainedValue() as URL?
    }
}
#endif
