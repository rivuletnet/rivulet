import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct TaildropNameTests {
    @Test func nextNamesFollowTheKernel() {
        // The kernel's cases, from Go's `TestNextFilename`: a name, its next and the one after.
        let cases: [(String, String, String)] = [
            ("foo", "foo (1)", "foo (2)"),
            ("foo(1)", "foo(1) (1)", "foo(1) (2)"),
            ("foo.tar", "foo (1).tar", "foo (2).tar"),
            ("foo.tar.gz", "foo (1).tar.gz", "foo (2).tar.gz"),
            (".bashrc", ".bashrc (1)", ".bashrc (2)"),
            ("fizz buzz.torrent", "fizz buzz (1).torrent", "fizz buzz (2).torrent"),
            ("rawr 2023.12.15.txt", "rawr 2023.12.15 (1).txt", "rawr 2023.12.15 (2).txt"),
            ("IMG_7934.JPEG", "IMG_7934 (1).JPEG", "IMG_7934 (2).JPEG"),
            ("my song.mp3", "my song (1).mp3", "my song (2).mp3"),
            ("archive.7z", "archive (1).7z", "archive (2).7z"),
            ("新完全マスター　N2　文法.pdf", "新完全マスター　N2　文法 (1).pdf", "新完全マスター　N2　文法 (2).pdf"),
        ]
        for (name, next, after) in cases {
            #expect(Taildrop.nextName(name) == next, "\(name)")
            #expect(Taildrop.nextName(next) == after, "\(next)")
        }
        #expect(Taildrop.nextName("foo (0)") == "foo (0) (1)")
        #expect(Taildrop.nextName("foo (99)") == "foo (100)")
    }

    @Test func savesNextToExistingFilesWithoutReplacingThem() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("rv-td-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        try Data("old".utf8).write(to: folder.appendingPathComponent("a.txt"))
        let (handle, temporary) = try Taildrop.reserve(in: folder, for: "a.txt")
        // A sandboxed tunnel may not `fstat` a passed file that is open for writing only.
        #expect(fcntl(handle.fileDescriptor, F_GETFL) & O_ACCMODE == O_RDWR)
        try handle.write(contentsOf: Data("new".utf8))
        try handle.close()
        #expect(temporary.lastPathComponent.hasPrefix(".a.txt."))
        let placed = try Taildrop.place(temporary, in: folder, as: "a.txt")
        #expect(placed.lastPathComponent == "a (1).txt")
        #expect(try Data(contentsOf: placed) == Data("new".utf8))
        #expect(try Data(contentsOf: folder.appendingPathComponent("a.txt")) == Data("old".utf8))
        #expect(!FileManager.default.fileExists(atPath: temporary.path))
    }
}

@MainActor @Suite struct TaildropStoreTests {
    func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("rv-in-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    @Test func savesReceivedFilesAndAnnouncesThem() async throws {
        let target = try folder()
        defer { try? FileManager.default.removeItem(at: target) }
        try Data("mine".utf8).write(to: target.appendingPathComponent("photo.jpg"))
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.taildropFolder = { target }
        var alerts: [Alert] = []
        store.onAlert = { if case .taildropReceived = $0 { alerts.append($0) } }
        store.start()
        #expect(await until { store.status.isOpen && !store.tailscale.isEmpty })
        kernel.receive("photo.jpg", Data("from the phone".utf8))
        kernel.push(.taildropReceived(TaildropReceived(filename: "photo.jpg", from: "phone.tailnet.example", name: "ts", size: 14)))
        let saved = target.appendingPathComponent("photo (1).jpg")
        #expect(await until { FileManager.default.fileExists(atPath: saved.path) })
        #expect(try Data(contentsOf: saved) == Data("from the phone".utf8))
        #expect(try Data(contentsOf: target.appendingPathComponent("photo.jpg")) == Data("mine".utf8))
        #expect(kernel.waiting.isEmpty)
        #expect(await until { !alerts.isEmpty })
        #expect(alerts.first == .taildropReceived(name: "photo (1).jpg", from: "phone.tailnet.example", url: saved))
        #expect(store.recent.first?.text.contains("photo (1).jpg") == true)
        // Nothing hidden is left behind.
        let left = try FileManager.default.contentsOfDirectory(atPath: target.path).sorted()
        #expect(left == ["photo (1).jpg", "photo.jpg"])
    }

    @Test func savesWhatArrivedWhileTheAppWasClosed() async throws {
        let target = try folder()
        defer { try? FileManager.default.removeItem(at: target) }
        let kernel = SampleKernel()
        kernel.receive("notes.txt", Data("waiting".utf8))
        var status = try #require((await kernel.call(Methods.tailscaleStatus, TailscaleQuery())).first)
        status.taildrop = TaildropStatus(enabled: true, toDirectory: false, waiting: 1)
        kernel.respond(Methods.tailscaleStatus.name, with: [status])
        let store = KernelStore(connection: kernel)
        store.taildropFolder = { target }
        store.start()
        let saved = target.appendingPathComponent("notes.txt")
        #expect(await until { FileManager.default.fileExists(atPath: saved.path) })
        #expect(try Data(contentsOf: saved) == Data("waiting".utf8))
    }

    @Test func withoutAFolderFilesStayInTheKernel() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.taildropFolder = { nil }
        store.start()
        #expect(await until { store.status.isOpen })
        kernel.receive("x.bin", Data("x".utf8))
        kernel.push(.taildropReceived(TaildropReceived(filename: "x.bin", from: "phone", name: "ts", size: 1)))
        try await Task.sleep(for: .milliseconds(100))
        #expect(kernel.waiting.keys.contains("x.bin"))
        #expect(!kernel.calls.contains("tailscale.file.take"))
    }

    @Test func sendsFilesAndFollowsTheirProgress() async throws {
        let source = try folder()
        defer { try? FileManager.default.removeItem(at: source) }
        let file = source.appendingPathComponent("report.pdf")
        try Data(repeating: 7, count: 1000).write(to: file)
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { !store.tailscale.isEmpty })
        let peer = try #require(store.tailscale.first?.peers.first { $0.taildropTarget == true })
        store.sendFiles([file], to: peer, endpoint: "ts")
        #expect(await until { kernel.sentFiles["report.pdf"]?.count == 1000 })
        let started = try #require(store.transfer(to: peer, endpoint: "ts"))
        #expect(started.state == .sending && started.size == 1000)
        #expect(store.transfer(to: peer, endpoint: "ts-2") == nil)
        kernel.push(.taildropSending(TaildropSending(
            filename: "report.pdf", id: started.id, name: "ts", sent: 500, size: 1000, state: .sending, target: peer.name)))
        #expect(await until { store.transfer(to: peer, endpoint: "ts")?.sent == 500 })
        #expect(Taildrop.progressText(store.transfer(to: peer, endpoint: "ts")!) == "发送中 50%")
        kernel.push(.taildropSending(TaildropSending(
            filename: "report.pdf", id: started.id, name: "ts", sent: 1000, size: 1000, state: .done, target: peer.name)))
        #expect(await until { store.transfer(to: peer, endpoint: "ts")?.state == .done })
        // Folders are not sent.
        store.sendFiles([source], to: peer, endpoint: "ts")
        #expect(store.actionError?.contains("文件夹") == true)
    }
}
