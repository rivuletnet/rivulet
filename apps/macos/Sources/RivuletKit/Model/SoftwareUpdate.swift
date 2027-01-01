#if os(macOS)
import CryptoKit
import Foundation
import RivuletControl

/// Puts the version the kernel downloaded in place of the app that runs, and opens it. The new app
/// then hands its kernel over (``ServiceController``), as after any other replacement.
@MainActor @Observable
public final class SoftwareUpdate {
    public private(set) var busy = false
    /// Why the last attempt changed nothing.
    public private(set) var error: String?

    typealias Accepts = @Sendable (InstallPlace, URL, AppRelease) -> Bool

    /// Writes the verified package into the open file.
    @ObservationIgnored let take: @Sendable (Int32) async throws -> Void
    @ObservationIgnored let running: URL
    /// Whether the app on the image may replace the one that runs.
    @ObservationIgnored let accepts: Accepts
    /// Opens the app at this place and ends this one.
    @ObservationIgnored public var reopen: @MainActor (URL) async throws -> Void = { _ in }

    public convenience init(connection: any KernelConnection) {
        self.init(take: { fd in
            _ = try await connection.call(Methods.updateTake, AppUpdateTake(), passing: fd, timeout: .seconds(120))
        })
    }

    init(
        take: @escaping @Sendable (Int32) async throws -> Void, running: URL = Bundle.main.bundleURL,
        accepts: @escaping Accepts = { $0.replaces($1, as: $2) }
    ) {
        self.take = take
        self.running = running
        self.accepts = accepts
    }

    public func install(_ release: AppRelease) {
        guard !busy else { return }
        busy = true
        error = nil
        Task {
            do {
                let (take, running, accepts) = (take, running, accepts)
                try await Task.detached { try await UpdatePackage.install(release, over: running, take: take, accepts: accepts) }.value
                try await reopen(running)
            } catch {
                self.error = KernelStore.message(error)
            }
            busy = false
        }
    }

    public func forgetError() { error = nil }
}

/// The disk image of a release on its way from the kernel, which alone can read its downloads, to the app's place.
package enum UpdatePackage {
    struct Failure: LocalizedError {
        package let errorDescription: String?
        init(_ text: String) { errorDescription = text }
    }

    private static let folder = "rivulet-update."

    /// Whether `volume` is a package this app opened itself.
    package static func holds(_ volume: URL) -> Bool { volume.path.contains("/" + folder) }

    static func install(
        _ release: AppRelease, over running: URL, take: @Sendable (Int32) async throws -> Void, accepts: SoftwareUpdate.Accepts
    ) async throws {
        guard running.pathExtension == "app" else { throw Failure(L("不是从 App 包运行")) }
        // A folder of its own that nobody else can enter.
        var template = Array(FileManager.default.temporaryDirectory.appending(path: folder + "XXXXXX").path.utf8CString)
        guard mkdtemp(&template) != nil else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
        let dir = URL(fileURLWithPath: template.withUnsafeBufferPointer { String(cString: $0.baseAddress!) }, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let image = dir.appending(path: "Rivulet.dmg"), mount = dir.appending(path: "image", directoryHint: .isDirectory)
        let fd = open(image.path, O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard fd >= 0 else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        try await take(fd)
        // From here to the end of the copy the file at the path stays the one that is checked now.
        let state = try state(of: image)
        try verify(file, is: release)
        try hdiutil("attach", "-quiet", "-nobrowse", "-noautoopen", "-noverify", "-readonly", "-mountpoint", mount.path, image.path)
        defer { try? hdiutil("detach", "-quiet", "-force", mount.path) }
        let new = InstallPlace(bundle: mount.appending(path: "Rivulet.app", directoryHint: .isDirectory))
        guard accepts(new, running, release) else { throw Failure(L("安装包的签名或版本不符")) }
        try requireSystem(new.bundle)
        try new.copy(to: running) { copy in
            guard try Self.state(of: image) == state, accepts(InstallPlace(bundle: copy), running, release) else { throw Failure(L("安装包已被更改")) }
        }
    }

    /// Which file is at a path and when it last changed.
    private struct State: Equatable {
        let device: dev_t, file: ino_t, size: off_t, seconds: Int, nanoseconds: Int
    }

    private static func state(of url: URL) throws -> State {
        var s = stat()
        guard lstat(url.path, &s) == 0 else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
        return State(device: s.st_dev, file: s.st_ino, size: s.st_size, seconds: s.st_ctimespec.tv_sec, nanoseconds: s.st_ctimespec.tv_nsec)
    }

    static func verify(_ file: FileHandle, is release: AppRelease) throws {
        try file.seek(toOffset: 0)
        var hash = SHA256(), size: UInt64 = 0
        while let part = try file.read(upToCount: 1 << 20), !part.isEmpty {
            hash.update(data: part)
            size += UInt64(part.count)
        }
        let digest = hash.finalize().map { String(format: "%02x", $0) }.joined()
        guard size == release.size, digest == release.sha256.lowercased() else { throw Failure(L("安装包校验失败")) }
    }

    /// An app this macOS cannot open must not take the place of one it can.
    private static func requireSystem(_ app: URL) throws {
        let info = NSDictionary(contentsOf: app.appending(path: "Contents/Info.plist"))
        guard let needed = info?["LSMinimumSystemVersion"] as? String else { return }
        let v = ProcessInfo.processInfo.operatingSystemVersion
        guard "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)".compare(needed, options: .numeric) != .orderedAscending else {
            throw Failure(L("需要 macOS %@ 或更高版本", needed))
        }
    }

    private static func hdiutil(_ arguments: String...) throws {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/hdiutil")
        p.arguments = arguments
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        try p.run()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else { throw Failure(L("无法打开安装包")) }
    }
}
#endif
