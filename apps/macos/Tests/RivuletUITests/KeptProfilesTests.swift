import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The configurations of a service that is not installed any more.
@MainActor @Suite struct KeptProfilesTests {
    private func folder() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appending(path: "kept-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir.appending(path: "profiles"), withIntermediateDirectories: true)
        func write(_ text: String, _ path: String) throws { try text.write(to: dir.appending(path: path), atomically: true, encoding: .utf8) }
        try write("{ \"route\": { \"rules\": [] } }", "config.jsonc")
        try write("{ // from the provider\n \"managed\": { \"url\": \"https://sub.example.net/a\" }, }", "profiles/air.jsonc")
        try write("{ \"outbounds\": [{ \"name\": \"hk\", \"type\": \"trojan\" }] }", "profiles/work.jsonc")
        try write("家里", "profiles/.name-00ff")
        try write(#"{"name":"air","epoch":3}"#, "profiles/.current-00ff")
        return dir
    }

    @Test func theFilesTellWhatThereIsAndWhichIsInUse() throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appending(path: "config.jsonc").path
        let kept = KeptProfiles.read(file)
        #expect(kept.profiles.map(\.name) == ["家里", "air", "work"])
        #expect(kept.profiles.map(\.current) == [false, true, false])
        #expect(kept.profiles.map { $0.startup == true } == [true, false, false])
        #expect(kept.profiles.map(\.source) == [nil, "https://sub.example.net/a", nil])
        #expect(kept.closed.isEmpty)
        // Those of the service are the administrator's.
        for name in ["work.jsonc", ".current-00ff"] {
            try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: dir.appending(path: "profiles/\(name)").path)
        }
        let closed = KeptProfiles.read(file)
        #expect(closed.closed == ["work"] && closed.profiles.count == 3)
        #expect(!closed.profiles.contains { $0.current })
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: dir.appending(path: "profiles/.current-00ff").path)
        // The one that was in use went.
        try FileManager.default.removeItem(at: dir.appending(path: "profiles/air.jsonc"))
        #expect(KeptProfiles.read(file).profiles.first { $0.current }?.name == "家里")
        #expect(KeptProfiles.read(dir.appending(path: "none.jsonc").path) == .none)
    }

    @Test func thePageListsThemWithoutAKernel() async throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let kernel = SampleKernel()
        let gone = RpcError(code: ErrorCode.unsupported, message: "not running")
        for method in [Methods.configGet.name, Methods.configHistory.name, Methods.profileList.name] { kernel.respond(method, with: gone) }
        let model = ConfigModel(store: KernelStore(connection: kernel))
        model.installed = dir.appending(path: "config.jsonc").path
        await model.load()
        #expect(model.profiles.count == 3 && model.currentProfile == "air" && model.generation == nil)
        model.view("work")
        #expect(model.viewing == "work" && model.requested == nil)
        model.view("air")
        #expect(model.viewing == nil)
    }

    /// The home page of one that does not run names what it starts on: as the kernel says that is
    /// on standby, or as the files do.
    @Test func theHomePageKnowsWhatItStartsOn() async throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let window = WindowModel(store: store)
        await window.readStartup()
        #expect(window.startup == nil)
        window.installed = dir.appending(path: "config.jsonc").path
        await window.readStartup()
        #expect(window.startup == "air")
        kernel.showProfiles()
        store.start()
        try #require(await until { store.status.isOpen })
        await window.readStartup()
        #expect(window.startup == "日常")
    }
}
