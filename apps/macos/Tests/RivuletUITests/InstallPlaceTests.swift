import Foundation
import Testing

@testable import RivuletKit

@Suite struct InstallPlaceTests {
    private func place(_ path: String, readOnly: Bool = false) -> InstallPlace {
        var p = InstallPlace(bundle: URL(fileURLWithPath: path))
        p.home = URL(fileURLWithPath: "/Users/someone")
        p.readOnly = { _ in readOnly }
        return p
    }

    @Test func onlyAPlaceItCannotStayInMakesItMove() {
        #expect(place("/private/var/folders/x/T/AppTranslocation/1-2/d/Rivulet.app").mustMove)
        #expect(place("/Volumes/Rivulet/Rivulet.app", readOnly: true).mustMove)
        #expect(place("/Users/someone/Downloads/Rivulet 2.app").mustMove)
        #expect(!place("/Applications/Rivulet.app").mustMove)
        #expect(!place("/Users/someone/Applications/Rivulet.app").mustMove)
        #expect(!place("/Users/someone/project/build/Rivulet.app").mustMove)
        #expect(!place("/Users/someone/Downloads/rivulet/.build/debug").mustMove, "swift run")
    }

    @Test func theCopyReplacesTheOldAppWithoutTheMarkOfADownload() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let source = dir.appending(path: "Rivulet 2.app"), applications = dir.appending(path: "Applications")
        for (app, text) in [(source, "new"), (applications.appending(path: "Rivulet.app"), "old")] {
            try FileManager.default.createDirectory(at: app.appending(path: "Contents"), withIntermediateDirectories: true)
            try text.write(to: app.appending(path: "Contents/file"), atomically: true, encoding: .utf8)
        }
        for file in [source, source.appending(path: "Contents/file")] {
            let mark = "0083;0;Safari;"
            #expect(setxattr(file.path, "com.apple.quarantine", mark, mark.utf8.count, 0, 0) == 0)
        }
        var place = InstallPlace(bundle: source)
        place.applications = applications
        let to = place.destination(name: "Rivulet")
        try place.copy(to: to)
        #expect(try String(contentsOf: to.appending(path: "Contents/file"), encoding: .utf8) == "new")
        for file in [to, to.appending(path: "Contents/file")] {
            #expect(getxattr(file.path, "com.apple.quarantine", nil, 0, 0, 0) == -1)
        }
        #expect(try FileManager.default.contentsOfDirectory(atPath: applications.path) == ["Rivulet.app"])
    }

    @Test func anAppNobodySignedIsNoUpdate() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let running = dir.appending(path: "old/Rivulet.app"), new = dir.appending(path: "new/Rivulet.app")
        for (app, version) in [(running, "261224.10.0101"), (new, "261225.09.0101")] {
            try FileManager.default.createDirectory(at: app.appending(path: "Contents"), withIntermediateDirectories: true)
            let info = ["CFBundleVersion": version, "CFBundleIdentifier": "dev.rivulet.Rivulet"] as NSDictionary
            #expect(info.write(to: app.appending(path: "Contents/Info.plist"), atomically: true))
        }
        #expect(!InstallPlace(bundle: new).updates(running))
    }
}
