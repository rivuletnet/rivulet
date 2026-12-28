import Foundation
import Testing

@testable import RivuletKit

/// The switch for `rivulet` in terminals, on a directory of its own.
@MainActor @Suite struct CommandLinkTests {
    let root: URL
    let defaults = AttentionTests.freshDefaults()
    var places: CommandLink.Places

    init() throws {
        // A name with a space and a quote, as a home directory may have.
        root = FileManager.default.temporaryDirectory.appending(path: "command link's \(UUID().uuidString)")
        let app = root.appending(path: "A.app")
        for directory in [app, root.appending(path: "usr"), root.appending(path: "Library")] {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        }
        places = CommandLink.Places(kernel: app.appending(path: "rivulet").path)
        places.link = root.appending(path: "usr/bin/rivulet").path
        places.pointer = root.appending(path: "Library/Rivulet/rivulet").path
        places.others = [root.appending(path: "usr/bin").path, root.appending(path: "brew").path]
        try Self.program(at: places.kernel, says: "one")
    }

    static func program(at path: String, says word: String) throws {
        try FileManager.default.createDirectory(atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        try word.write(toFile: path, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: path)
    }

    func command(_ admin: AdminRunner = Shell(), kernel: String? = nil) -> CommandLink {
        var places = places
        if let kernel { places.kernel = kernel }
        return CommandLink(places: places, admin: admin, defaults: defaults)
    }

    /// What the link leads to. Not run: the system checks each new program for a while, and
    /// the other tests wait for the main actor meanwhile.
    func runs() -> String? {
        guard FileManager.default.isExecutableFile(atPath: places.link) else { return nil }
        return try? String(contentsOfFile: places.link, encoding: .utf8)
    }

    func contents() -> [String] {
        (FileManager.default.enumerator(atPath: root.path)?.allObjects as? [String])?.sorted() ?? []
    }

    @Test func turnsOnAndLeavesNothingBehind() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let before = contents()
        let c = command()
        #expect(c.state == .off && c.other == nil)
        await c.set(true)
        #expect(c.state == .on && c.failure == nil)
        #expect(runs() == "one")
        #expect(command().state == .on)
        await c.set(false)
        #expect(c.state == .off && c.failure == nil)
        #expect(contents() == before)
    }

    @Test func keepsADirectoryThatWasThere() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let bin = (places.link as NSString).deletingLastPathComponent
        try FileManager.default.createDirectory(atPath: bin, withIntermediateDirectories: true)
        let c = command()
        await c.set(true)
        await c.set(false)
        #expect(FileManager.default.fileExists(atPath: bin) && c.state == .off)
    }

    /// Said before the system's prompt, which has words of its own.
    @Test func saysWhatThePasswordIsForOnlyWhereItAsks() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let admin = FakeAdmin()
        let c = command(admin)
        #expect(c.purpose(true) == "让终端里能用 rivulet 命令" && c.purpose(false) == "去掉终端里的 rivulet 命令")
        await c.set(true)
        #expect(admin.purposes == ["让终端里能用 rivulet 命令"])
        try FileManager.default.createDirectory(atPath: (places.link as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        #expect(c.purpose(true) == nil)
    }

    @Test func followsTheAppWhenItMoves() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        await command().set(true)
        let moved = root.appending(path: "B.app/rivulet").path
        try FileManager.default.removeItem(atPath: places.kernel)
        try Self.program(at: moved, says: "two")
        #expect(runs() == nil)
        let opened = command(Refusing(), kernel: moved)
        #expect(opened.state == .on && runs() == "two")
        // Another copy of the app does not take the command over.
        _ = command(Refusing(), kernel: root.appending(path: "C.app/rivulet").path)
        #expect(runs() == "two")
    }

    @Test func leavesAnotherRivuletAlone() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        try Self.program(at: places.link, says: "theirs")
        let c = command()
        #expect(c.state == .taken && c.other == places.link)
        await c.set(true)
        await c.set(false)
        #expect(runs() == "theirs" && c.state == .taken)
        #expect(!FileManager.default.fileExists(atPath: places.pointer))
        // A dangling link is someone's too.
        try FileManager.default.removeItem(atPath: places.link)
        try FileManager.default.createSymbolicLink(atPath: places.link, withDestinationPath: "/nowhere/rivulet")
        c.refresh()
        #expect(c.state == .taken)
        // Elsewhere on the search path it is told of, and nothing more.
        try FileManager.default.removeItem(atPath: places.link)
        let brew = root.appending(path: "brew/rivulet").path
        try Self.program(at: brew, says: "brew")
        await c.set(true)
        #expect(c.state == .on && c.other == brew && runs() == "one")
        await c.set(false)
        #expect(c.state == .off && FileManager.default.fileExists(atPath: brew))
    }

    @Test func aRefusedPasswordChangesNothing() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let before = contents()
        let c = command(Refusing())
        await c.set(true)
        #expect(c.state == .off && c.failure == nil && contents() == before)
        let broken = command(Refusing(cancelled: false))
        await broken.set(true)
        #expect(broken.state == .off && broken.failure == "no" && contents() == before)
        // On stays on when removing it is refused.
        await command().set(true)
        try? FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: (places.link as NSString).deletingLastPathComponent)
        let on = command(Refusing())
        await on.set(false)
        #expect(on.state == .on && runs() == "one")
        try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: (places.link as NSString).deletingLastPathComponent)
    }

    /// Runs the administrator's command as the user.
    struct Shell: AdminRunner {
        func run(_ command: String, to purpose: String) -> Result<Void, ServiceError> {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/bin/sh")
            p.arguments = ["-c", command]
            guard (try? p.run()) != nil else { return .failure(ServiceError("sh")) }
            p.waitUntilExit()
            return p.terminationStatus == 0 ? .success(()) : .failure(ServiceError("exit \(p.terminationStatus)"))
        }
    }

    struct Refusing: AdminRunner {
        var cancelled = true
        func run(_ command: String, to purpose: String) -> Result<Void, ServiceError> { .failure(ServiceError("no", cancelled: cancelled)) }
    }
}
