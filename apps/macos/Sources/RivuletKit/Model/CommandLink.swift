#if os(macOS)
import Foundation
import Observation

/// The command `rivulet` for the user's terminals and for what runs in them.
///
/// `/usr/local/bin` is the one directory every shell on macOS searches that the system leaves
/// to others: `/etc/paths` lists it, so no shell configuration changes. It is root's, and
/// asks for the administrator password. The link there leads to a second one in the user's
/// Library, which leads to the kernel in the app: when the app has moved, it sets that one
/// again as it opens, without the password.
@MainActor @Observable
public final class CommandLink {
    public struct Places: Sendable {
        /// The kernel the command runs, in the app.
        public var kernel: String
        public var link = "/usr/local/bin/rivulet"
        /// The link the user owns.
        public var pointer = NSHomeDirectory() + "/Library/Application Support/Rivulet/rivulet"
        /// Where else a terminal may find a `rivulet`.
        public var others: [String] = Places.searched()

        public init(kernel: String) { self.kernel = kernel }

        /// The system's search path and where people and package managers put commands.
        static func searched() -> [String] {
            let extra = (try? FileManager.default.contentsOfDirectory(atPath: "/etc/paths.d"))?.sorted().map { "/etc/paths.d/\($0)" } ?? []
            let listed = (["/etc/paths"] + extra).flatMap { file in
                ((try? String(contentsOfFile: file, encoding: .utf8)) ?? "").split(separator: "\n").map(String.init)
            }
            let usual = ["/.local/bin", "/bin", "/.cargo/bin"].map { NSHomeDirectory() + $0 } + ["/opt/homebrew/bin", "/opt/local/bin"]
            return (listed + usual).reduce(into: []) { if !$0.contains($1) { $0.append($1) } }
        }
    }

    public enum State: Equatable, Sendable {
        case off, on
        /// Something else is at the link's place; it is left alone.
        case taken
    }

    public private(set) var state: State = .off
    /// Another `rivulet` a terminal may find, which the switch neither made nor removes.
    public private(set) var other: String?
    public private(set) var failure: String?
    /// The administrator's command runs, or its prompt is up.
    public private(set) var busy = false
    @ObservationIgnored public let places: Places
    @ObservationIgnored private let admin: AdminRunner
    @ObservationIgnored private let defaults: UserDefaults
    /// Whether turning it on made the link's directory: turning it off removes it too.
    static let madeDirectoryKey = "commandMadeDirectory"

    public init(places: Places, admin: AdminRunner, defaults: UserDefaults = .standard) {
        self.places = places
        self.admin = admin
        self.defaults = defaults
        refresh()
        if state == .on, !FileManager.default.fileExists(atPath: places.pointer) { try? point() }
    }

    /// Reads what is there again: a package manager may have been at work meanwhile.
    public func refresh() {
        let files = FileManager.default
        if (try? files.destinationOfSymbolicLink(atPath: places.link)) == places.pointer {
            state = .on
        } else {
            state = (try? files.attributesOfItem(atPath: places.link)) == nil ? .off : .taken
        }
        other = state == .taken ? places.link : places.others.map { $0 + "/rivulet" }.first {
            $0 != places.link && files.isExecutableFile(atPath: $0)
        }
    }

    /// What the administrator's password is for when the switch turns; nil when it asks for
    /// none, where the user may write already, as with Homebrew on Intel.
    public func purpose(_ on: Bool) -> String? {
        guard !FileManager.default.isWritableFile(atPath: directory) else { return nil }
        return on ? L("让终端里能用 rivulet 命令") : L("去掉终端里的 rivulet 命令")
    }

    /// Takes the link away, in the shell.
    private var removal: String {
        let link = ServiceController.quote(places.link)
        var command = "[ \"$(/usr/bin/readlink \(link))\" = \(ServiceController.quote(places.pointer)) ] && /bin/rm \(link)"
        if defaults.bool(forKey: Self.madeDirectoryKey) {
            command += " && { /bin/rmdir \(ServiceController.quote(directory)) 2>/dev/null || true; }"
        }
        return command
    }

    /// The administrator's part of taking the command away with the app; nil while it is off.
    /// ``removed()`` does the user's.
    func uninstall() -> String? {
        refresh()
        return state == .on ? removal : nil
    }

    func removed() {
        refresh()
        guard state != .on else { return }
        defaults.removeObject(forKey: Self.madeDirectoryKey)
        forget()
    }

    private var directory: String { (places.link as NSString).deletingLastPathComponent }

    public func set(_ on: Bool) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        refresh()
        failure = nil
        guard state != .taken, on != (state == .on) else { return }
        let quote = ServiceController.quote
        let link = quote(places.link), pointer = quote(places.pointer), folder = quote(directory)
        let made = !FileManager.default.fileExists(atPath: directory)
        do {
            if on {
                try point()
                // Fails rather than replace what appeared there since.
                try await run("/bin/mkdir -p \(folder) && [ ! -e \(link) ] && /bin/ln -sn \(pointer) \(link)", for: purpose(on))
                defaults.set(made, forKey: Self.madeDirectoryKey)
            } else {
                try await run(removal, for: purpose(on))
                defaults.removeObject(forKey: Self.madeDirectoryKey)
            }
        } catch let e as ServiceError {
            if !e.cancelled { failure = ServiceFailure.clean(e.message) }
        } catch {
            failure = error.localizedDescription
        }
        refresh()
        if state != .on { forget() }
    }

    /// As the administrator for `purpose`, or as the user.
    private func run(_ command: String, for purpose: String?) async throws {
        if let purpose { return try await admin.run(command, to: purpose).get() }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", command]
        let output = Pipe()
        p.standardError = output
        try p.run()
        let text = String(decoding: output.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        p.waitUntilExit()
        if p.terminationStatus != 0 { throw ServiceError(text.isEmpty ? "exit \(p.terminationStatus)" : text) }
    }

    private func point() throws {
        let files = FileManager.default
        try files.createDirectory(atPath: (places.pointer as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        if (try? files.destinationOfSymbolicLink(atPath: places.pointer)) != nil { try files.removeItem(atPath: places.pointer) }
        try files.createSymbolicLink(atPath: places.pointer, withDestinationPath: places.kernel)
    }

    /// Removes the user's link, and its directory with nothing else in it.
    private func forget() {
        let files = FileManager.default
        guard (try? files.destinationOfSymbolicLink(atPath: places.pointer)) != nil else { return }
        try? files.removeItem(atPath: places.pointer)
        rmdir((places.pointer as NSString).deletingLastPathComponent)
    }
}
#endif
