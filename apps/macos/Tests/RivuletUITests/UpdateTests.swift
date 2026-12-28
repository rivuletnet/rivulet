import CryptoKit
import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// A newer version of the app: what is told of it, and putting it in place.
@MainActor
@Suite struct UpdateTests {
    nonisolated static func release(_ version: String = "9.1.0", size: UInt64 = 200, sha256: String = "") -> AppRelease {
        AppRelease(filename: "Rivulet.dmg", minimumOs: "macOS 27", published: 1, sha256: sha256, size: size, summary: "- 一", version: version)
    }

    static func status(_ phase: UpdatePhase, _ release: AppRelease? = release(), downloaded: UInt64 = 0) -> AppUpdate {
        AppUpdate(daily: true, downloaded: downloaded, phase: phase, release: release)
    }

    @Test func whatIsShownFollowsTheKernel() {
        func look(_ s: AppUpdate, app: String = "9.0.9") -> UpdateLook? { UpdateLook(s, app: app) }
        #expect(look(Self.status(.noSource, nil)) == nil && look(Self.status(.unsupported, nil)) == nil && look(Self.status(.unknown("new"))) == nil)
        #expect(look(Self.status(.unchecked, nil)) == .unknown && UpdateLook.unknown.text == nil)
        #expect(look(Self.status(.unpublished, nil)) == .current && look(Self.status(.current, nil))?.text == "已是最新版本")
        #expect(look(Self.status(.downloading, downloaded: 85)) == .downloading(percent: 42))
        #expect(UpdateLook.downloading(percent: 42).text == "正在下载 42%")
        #expect(look(Self.status(.ready, downloaded: 200)) == .ready(Self.release()))
        #expect(look(Self.status(.failed, nil))?.text == "检查失败")
        #expect(look(Self.status(.failed, downloaded: 85))?.text == "下载失败")
        // The app is that version already; its kernel has yet to follow.
        #expect(look(Self.status(.ready), app: "9.1.0") == .current)
        #expect(look(Self.status(.ready), app: "9.10.0") == .current)
    }

    @Test func notesArePlainLines() {
        let notes = UpdateNotes("# 新的\n\n- 规则可以加注释\r\n* <b>粗</b>\n  • [链接](https://example.com)\n-没有空格\n#1 正文")
        #expect(notes.lines == [
            .init(kind: .heading, text: "新的"), .init(kind: .item, text: "规则可以加注释"), .init(kind: .item, text: "<b>粗</b>"),
            .init(kind: .item, text: "[链接](https://example.com)"), .init(kind: .text, text: "-没有空格"), .init(kind: .text, text: "#1 正文"),
        ])
    }

    private func opened(_ status: AppUpdate) async -> (SampleKernel, WindowModel) {
        let kernel = SampleKernel()
        kernel.respond(Methods.updateStatus.name, with: status)
        let model = WindowModel(store: KernelStore(connection: kernel))
        model.store.appVersion = "9.0.9"
        model.store.start()
        #expect(await until { model.store.isRead })
        return (kernel, model)
    }

    @Test func itIsToldOnceItIsHere() async {
        let (kernel, model) = await opened(Self.status(.downloading, downloaded: 100))
        let store = model.store
        #expect(kernel.subscriptions.last?.contains(.updateChanged) == true)
        func told() -> DeviceActivity.Item? { DeviceActivity(store: store, report: nil).notices.first { $0.id == "update:9.1.0" } }
        #expect(told() == nil)
        kernel.push(.updateChanged(Self.status(.ready)))
        #expect(await until { told() != nil })
        #expect(told()?.attention.text == "Rivulet 9.1.0 现已可用" && told()?.tone == .done && told()?.waits == true)
        // It waits for the app to be in use, floats then, and never again.
        var arrivals = NoticeArrivals()
        #expect(arrivals.take([told()!], now: 1_000_000, showing: false).isEmpty)
        #expect(arrivals.take([told()!], now: 9_000_000, showing: true) == ["update:9.1.0"])
        #expect(arrivals.take([told()!], now: 9_000_100, showing: true).isEmpty)
        store.toldUpdate()
        #expect(told()?.waits == false)
        // The daily check does not take it out of the toolbar meanwhile.
        kernel.push(.updateChanged(Self.status(.checking)))
        #expect(await until { store.update == .checking })
        #expect(told() != nil)
        _ = model.perform(.openUpdate)
        #expect(model.showsUpdate)
        kernel.push(.updateChanged(Self.status(.current, nil)))
        #expect(await until { told() == nil })
    }

    @Test func aVersionToldIsRememberedUntilTheNext() async {
        let name = "UpdateTests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defer { defaults.removePersistentDomain(forName: name) }
        let (_, first) = await opened(Self.status(.ready))
        first.store.updateMemory = defaults
        first.store.toldUpdate()
        let (kernel, second) = await opened(Self.status(.ready))
        second.store.updateMemory = defaults
        #expect(DeviceActivity(store: second.store, report: nil).changes.map(\.waits) == [false])
        kernel.push(.updateChanged(Self.status(.ready, Self.release("9.2.0"))))
        #expect(await until { DeviceActivity(store: second.store, report: nil).changes.map(\.waits) == [true] })
    }

    @Test func theNotificationsFollowWhatIsHere() async {
        let name = "UpdateTests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defer { defaults.removePersistentDomain(forName: name) }
        let kernel = SampleKernel()
        kernel.respond(Methods.updateStatus.name, with: Self.status(.ready))
        let store = KernelStore(connection: kernel)
        store.appVersion = "9.0.9"
        store.updateMemory = defaults
        var told: [Alert] = []
        store.onAlert = { if case .updateReady = $0 { told.append($0) } else if $0 == .updateGone { told.append($0) } }
        // Opened by the notification, the window waits for the kernel's word.
        let model = WindowModel(store: store)
        model.attach()
        _ = model.perform(.openUpdate)
        #expect(!model.showsUpdate)
        store.start()
        #expect(await until { model.showsUpdate })
        #expect(told == [.updateReady(version: "9.1.0")])
        // The daily check says nothing new.
        kernel.push(.updateChanged(Self.status(.checking)))
        kernel.push(.updateChanged(Self.status(.ready)))
        kernel.push(.updateChanged(Self.status(.current, nil)))
        #expect(await until { told.last == .updateGone })
        #expect(told.count == 2)
        // Once the window told of it, the notification has nothing to add, nor is there another.
        kernel.push(.updateChanged(Self.status(.ready)))
        #expect(await until { told.count == 3 })
        store.toldUpdate()
        #expect(told.count == 4 && told.last == .updateGone)
        kernel.push(.updateChanged(Self.status(.current, nil)))
        kernel.push(.updateChanged(Self.status(.ready)))
        #expect(await until { store.updateReady != nil && told.count == 5 })
        #expect(told.last == .updateGone)
        // The version that runs has nothing to install: what was told before goes.
        let again = SampleKernel()
        again.respond(Methods.updateStatus.name, with: Self.status(.ready))
        let next = KernelStore(connection: again)
        next.appVersion = "9.1.0"
        var after: [Alert] = []
        next.onAlert = { if $0 == .updateGone { after.append($0) } }
        next.start()
        #expect(await until { after.count == 1 })
    }

    @Test func whatTheUsersCheckFindsIsDownloaded() async {
        let (kernel, model) = await opened(Self.status(.current, nil))
        kernel.respond(Methods.updateCheck.name, with: Self.status(.checking, nil))
        kernel.respond(Methods.updateDownload.name, with: Self.status(.downloading))
        model.store.checkUpdate()
        #expect(await until { model.store.update == .checking })
        kernel.push(.updateChanged(Self.status(.available)))
        #expect(await until { model.store.update == .downloading(percent: 0) })
        // What the kernel finds by itself it also downloads by itself, or leaves.
        kernel.push(.updateChanged(Self.status(.available)))
        #expect(await until { model.store.update == .found("9.1.0") })
        #expect(kernel.calls.count { $0 == "update.download" } == 1)
        model.store.setUpdatesDaily(false)
        #expect(await until { kernel.sent.contains { $0.method == "update.set" && $0.params == #"{"daily":false}"# } })
    }

    // MARK: Putting it in place

    private struct Place {
        let dir: URL
        var app: URL { dir.appending(path: "Applications/Rivulet.app") }
        var image: URL { dir.appending(path: "new.dmg") }
        var version: String? { try? String(contentsOf: app.appending(path: "Contents/file"), encoding: .utf8) }
        var release: AppRelease {
            let data = (try? Data(contentsOf: image)) ?? Data()
            return UpdateTests.release(size: UInt64(data.count), sha256: SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined())
        }

        init(system: String = "27.0") throws {
            dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
            for (app, text) in [(app, "old"), (dir.appending(path: "stage/Rivulet.app"), "new")] {
                try FileManager.default.createDirectory(at: app.appending(path: "Contents"), withIntermediateDirectories: true)
                try text.write(to: app.appending(path: "Contents/file"), atomically: true, encoding: .utf8)
                #expect((["LSMinimumSystemVersion": system] as NSDictionary).write(to: app.appending(path: "Contents/Info.plist"), atomically: true))
            }
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/hdiutil")
            p.arguments = ["create", "-quiet", "-volname", "Rivulet", "-srcfolder", dir.appending(path: "stage").path, "-fs", "HFS+", "-format", "ULFO", image.path]
            try p.run()
            p.waitUntilExit()
            #expect(p.terminationStatus == 0)
        }

        func remove() { try? FileManager.default.removeItem(at: dir) }

        /// Writes the image as the kernel does.
        func take(_ fd: Int32) throws {
            try FileHandle(fileDescriptor: dup(fd), closeOnDealloc: true).write(contentsOf: Data(contentsOf: image))
        }
    }

    @Test func theVerifiedImageTakesThePlaceOfTheApp() async throws {
        let place = try Place()
        defer { place.remove() }
        let update = SoftwareUpdate(take: { try place.take($0) }, running: place.app, accepts: { _, _, _ in true })
        var opened: URL?
        update.reopen = { opened = $0 }
        update.install(place.release)
        #expect(update.busy)
        #expect(await until { !update.busy })
        #expect(update.error == nil && opened == place.app && place.version == "new")
        #expect(try FileManager.default.contentsOfDirectory(atPath: place.app.deletingLastPathComponent().path) == ["Rivulet.app"])
    }

    @Test func whatDoesNotPassChangesNothing() async throws {
        let place = try Place(), newer = try Place(system: "99.0")
        defer {
            place.remove()
            newer.remove()
        }
        func attempt(_ p: Place, _ release: AppRelease, take: @escaping @Sendable (Int32) async throws -> Void, accepts: @escaping SoftwareUpdate.Accepts = { _, _, _ in true }) async -> String? {
            let update = SoftwareUpdate(take: take, running: p.app, accepts: accepts)
            update.reopen = { _ in Issue.record("reopened") }
            update.install(release)
            #expect(await until { !update.busy })
            #expect(p.version == "old")
            return update.error
        }
        var other = place.release
        other.sha256 = String(repeating: "0", count: 64)
        #expect(await attempt(place, other, take: { try place.take($0) }) == "安装包校验失败")
        #expect(await attempt(place, place.release, take: { _ in }) == "安装包校验失败")
        #expect(await attempt(place, place.release, take: { try place.take($0) }, accepts: { _, _, _ in false }) == "安装包的签名或版本不符")
        #expect(await attempt(newer, newer.release, take: { try newer.take($0) }) == "需要 macOS 99.0 或更高版本")
        #expect(await attempt(place, place.release, take: { _ in throw RpcError(code: ErrorCode.notFound, message: "no verified update is ready") }) != nil)
        // Written to once more after it was checked.
        let kept = Kept()
        #expect(await attempt(place, place.release, take: { fd in
            try place.take(fd)
            kept.fd = dup(fd)
        }, accepts: { _, _, _ in
            fchmod(kept.fd, 0o400)
            return true
        }) == "安装包已被更改")
        close(kept.fd)
    }

    private final class Kept: @unchecked Sendable { var fd: Int32 = -1 }

    @Test func aTeamsAppGivesWayOnlyToItsTeam() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        func app(_ name: String, _ version: String, id: String = "dev.rivulet.Rivulet") throws -> URL {
            let app = dir.appending(path: "\(name)/Rivulet.app")
            try FileManager.default.createDirectory(at: app.appending(path: "Contents/MacOS"), withIntermediateDirectories: true)
            try FileManager.default.copyItem(atPath: "/usr/bin/true", toPath: app.appending(path: "Contents/MacOS/Rivulet").path)
            let info = ["CFBundleShortVersionString": version, "CFBundleIdentifier": id, "CFBundleExecutable": "Rivulet", "CFBundlePackageType": "APPL"] as NSDictionary
            #expect(info.write(to: app.appending(path: "Contents/Info.plist"), atomically: true))
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
            p.arguments = ["--force", "--sign", "-", app.path]
            p.standardError = FileHandle.nullDevice
            try p.run()
            p.waitUntilExit()
            #expect(p.terminationStatus == 0)
            return app
        }
        func release(_ version: String) -> AppRelease {
            var release = Self.release(size: 1, sha256: "")
            release.version = version
            return release
        }
        let running = try app("old", "0.9.0"), new = InstallPlace(bundle: try app("new", "0.10.0"))
        #expect(InstallPlace.team(running) == nil)
        #expect(new.replaces(running, as: release("0.10.0")))
        // Not the release's version, no later one, another app.
        #expect(!new.replaces(running, as: release("0.11.0")))
        #expect(!new.replaces(new.bundle, as: release("0.10.0")))
        #expect(!InstallPlace(bundle: running).replaces(new.bundle, as: release("0.9.0")))
        #expect(!InstallPlace(bundle: try app("other", "0.10.0", id: "dev.rivulet.Other")).replaces(running, as: release("0.10.0")))
        // Nobody's build in place of a team's.
        #expect(!new.replaces(running, as: release("0.10.0"), team: { _ in "ABCDE12345" }))
        // Changed since it was signed.
        try "x".write(to: new.bundle.appending(path: "Contents/more"), atomically: true, encoding: .utf8)
        #expect(!new.replaces(running, as: release("0.10.0")))
    }

    // MARK: Edits

    @Test func anEditIsAskedAboutBeforeTheUpdate() async {
        let (_, model) = await opened(Self.status(.ready))
        var gone = 0
        model.settleDrafts { gone += 1 }
        #expect(gone == 1)
        model.page = .config
        #expect(await until { model.config?.draft.isEmpty == false })
        model.config?.draft += "\n// 还没保存"
        model.page = .overview
        model.settleDrafts { gone += 1 }
        #expect(gone == 1 && model.page == .config && model.confirmLeaving)
        model.discardAndLeave()
        #expect(gone == 2 && !model.hasDraft)
    }
}
