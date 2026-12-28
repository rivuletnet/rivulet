import CoreGraphics
import Foundation
import ImageIO
import RivuletControl
import Testing
import UniformTypeIdentifiers

@testable import RivuletKit

/// A clock tests move.
final class TestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var value = Date(timeIntervalSince1970: 1_800_000_000)
    var now: Date { lock.withLock { value } }
    func advance(_ s: TimeInterval) { lock.withLock { value += s } }
}

/// A square PNG of `size` px, opaque or with transparent corners.
func png(size: Int, opaque: Bool = true, alpha: CGFloat = 1) -> Data {
    let ctx = CGContext(
        data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4, space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.setFillColor(red: 0.9, green: 0.1, blue: 0.1, alpha: alpha)
    if opaque {
        ctx.fill(CGRect(x: 0, y: 0, width: size, height: size))
    } else {
        ctx.fillEllipse(in: CGRect(x: size / 4, y: size / 4, width: size / 2, height: size / 2))
    }
    let out = NSMutableData()
    let dest = CGImageDestinationCreateWithData(out, UTType.png.identifier as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    CGImageDestinationFinalize(dest)
    return out as Data
}

@Suite struct SiteIconsTests {
    let dir: URL
    let clock = TestClock()

    init() {
        dir = FileManager.default.temporaryDirectory.appending(path: "site-icons-\(UUID().uuidString)")
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["RIVULET_INSIGHT_ICONS"] != nil))
    func decodePublicIcons() throws {
        let path = try #require(ProcessInfo.processInfo.environment["RIVULET_INSIGHT_ICONS"])
        let folder = URL(fileURLWithPath: path)
        let output = folder.appending(path: "apple")
        try FileManager.default.createDirectory(at: output, withIntermediateDirectories: false)
        let files = try FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)
        for file in files where file.pathExtension == "bin" {
            if let data = SiteIconImage.png(from: try Data(contentsOf: file), minSide: 16) {
                try data.write(to: output.appending(path: file.deletingPathExtension().lastPathComponent + ".png"))
            }
        }
    }

    @Test func cornersTellAFullIconFromAGlyph() {
        #expect(SiteIconImage.opaqueCorners(SiteIconImage.image(png(size: 64))!))
        #expect(!SiteIconImage.opaqueCorners(SiteIconImage.image(png(size: 64, opaque: false))!))
    }

    private var nowMs: UInt64 { UInt64(clock.now.timeIntervalSince1970 * 1000) }

    func loader() -> SiteIconLoader {
        let clock = clock
        return SiteIconLoader(directory: dir, now: { clock.now })
    }

    private func site(_ name: String, _ host: String?, kind: InsightSubjectKind = .domain) -> InsightSite {
        InsightSite(hosts: [], iconDomain: host, kind: kind, name: name)
    }

    @Test @MainActor func onlyExplicitDomainsRefreshAndOverlappingReportsShareTheRequest() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try png(size: 24).write(to: dir.appending(path: "apple.com.png"))
        let icons = SiteIcons(loader: loader())
        let good = site("apple.com", "apple.com")
        let invalid = ["atlas:apple.com", "legacy:apple.com", "apple", "../apple.com", "a..com", "Apple.com", "127.0.0.1"]
        let sites = invalid.map { site($0, $0) } + [
            site("apple.com", nil), site("apple.com", "www.apple.com"), site("apple.com", "apple.com", kind: .service),
            site("apple", "apple.com", kind: .service), site("apple.com", "apple.com", kind: .other),
        ]
        await icons.refresh(sites) { _ in Issue.record("invalid site requested"); throw CancellationError() }
        #expect(icons.icon(for: "apple.com") == nil)
        var requests: [String] = []
        await icons.refresh([good, good]) { domain in
            requests.append(domain)
            await icons.refresh([good]) { _ in Issue.record("duplicate in flight"); throw CancellationError() }
            return InsightIcon(domain: domain, image: png(size: 36).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        #expect(requests == ["apple.com"])
        #expect(icons.icon(for: "apple.com")?.image.width == 36)
        #expect(icons.icon(for: "www.apple.com") == nil)
        for id in invalid { #expect(icons.icon(for: id) == nil) }
    }

    @Test @MainActor func onlySitesAPageShowsAreFetched() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let names = ["apple.com", "ads.example", "example.org"]
        let icons = SiteIcons(loader: loader())
        var requests: [String] = []
        let now = nowMs
        let fetch: SiteIcons.Fetch = { domain in
            requests.append(domain)
            return InsightIcon(domain: domain, image: png(size: 32).base64EncodedString(), service: domain, verifiedMs: now)
        }
        await icons.offer(names.map { site($0, $0) }, fetch: fetch)
        #expect(requests.isEmpty)
        // Shown after the report, then before one.
        #expect(icons.icon(for: "apple.com") == nil)
        for _ in 0..<200 where icons.icon(for: "apple.com") == nil { try await Task.sleep(for: .milliseconds(10)) }
        #expect(icons.icon(for: "apple.com") != nil && requests == ["apple.com"])
        let later = SiteIcons(loader: loader())
        #expect(later.icon(for: "example.org") == nil)
        await later.offer(names.map { site($0, $0) }, fetch: fetch)
        #expect(later.icon(for: "example.org") != nil && requests == ["apple.com", "example.org"])
        // One kept on this device needs no asking.
        #expect(later.icon(for: "apple.com") != nil)
    }

    @Test func responseMustMatchBothKeysAndDecodeToAVisibleThumbnail() async {
        defer { try? FileManager.default.removeItem(at: dir) }
        let cache = loader()
        let key = "apple.com"
        let data = png(size: 32).base64EncodedString()
        for bad in [
            InsightIcon(domain: key, image: data),
            InsightIcon(domain: "www.apple.com", image: data, service: key),
            InsightIcon(domain: key, image: data, service: "site:apple"),
            InsightIcon(domain: key, service: key),
            InsightIcon(domain: key, image: png(size: 8).base64EncodedString(), service: key),
            InsightIcon(domain: key, image: png(size: 32, alpha: 0).base64EncodedString(), service: key),
            InsightIcon(domain: key, image: "%%%", service: key),
            InsightIcon(domain: key, image: (png(size: 32) + Data(count: 131072)).base64EncodedString(), service: key),
        ] {
            #expect(await cache.accept(bad, for: key) == nil)
        }
        #expect(await cache.cached(key) == nil)
    }

    @Test @MainActor func coldHitsAreVisibleBeforeTheFirstMissFinishes() async {
        defer { try? FileManager.default.removeItem(at: dir) }
        let hit = site("google.com", "google.com")
        let miss = site("example.com", "example.com")
        await SiteIcons(loader: loader()).refresh([hit]) { domain in
            InsightIcon(domain: domain, image: png(size: 32).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        let restarted = SiteIcons(loader: loader())
        var requests: [String] = []
        await restarted.refresh([miss, hit]) { domain in
            requests.append(domain)
            #expect(restarted.icon(for: "google.com")?.image.width == 32)
            return InsightIcon(domain: domain, service: domain)
        }
        #expect(requests == ["example.com"])
    }

    @Test @MainActor func kernelCacheHitsKeepTheirAgeAcrossRestartsAndRetryAfterFiveMinutes() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let key = "apple.com"
        let sites = [site(key, key)]
        let verified = nowMs
        let data = png(size: 32).base64EncodedString()
        let reply = try JSONDecoder().decode(InsightIcon.self, from: Data("""
            {"domain":"apple.com","service":"apple.com","image":"\(data)","verified_ms":\(verified)}
            """.utf8))
        clock.advance(SiteIconLoader.keep - 1)
        let icons = SiteIcons(loader: loader())
        await icons.refresh(sites) { _ in reply }
        #expect(icons.icon(for: key) != nil)
        let restarted = SiteIcons(loader: loader())
        await restarted.refresh(sites) { _ in Issue.record("still fresh"); throw CancellationError() }
        #expect(restarted.icon(for: key) != nil)
        clock.advance(1)
        var attempts = 0
        for cache in [icons, restarted] {
            await cache.refresh(sites) { _ in attempts += 1; return reply }
        }
        #expect(attempts == 2)
        clock.advance(299)
        await restarted.refresh(sites) { _ in Issue.record("retry too early"); throw CancellationError() }
        clock.advance(1)
        await restarted.refresh(sites) { _ in attempts += 1; return reply }
        #expect(attempts == 3)
        clock.advance(SiteIconLoader.maxAge - SiteIconLoader.keep - 301)
        #expect(restarted.icon(for: key) != nil)
        #expect(await loader().cached(key) != nil)
        clock.advance(1)
        #expect(restarted.icon(for: key) == nil)
        #expect(await loader().cached(key) == nil)
    }

    @Test @MainActor func invalidTimesAreRejectedAndLegacyImagesAreTransient() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let key = "apple.com"
        let sites = [site(key, key)]
        let cache = loader()
        let data = png(size: 32).base64EncodedString()
        for time in [0, nowMs + 1, UInt64.max, nowMs - UInt64(SiteIconLoader.maxAge * 1000)] {
            let reply = InsightIcon(domain: key, image: data, service: key, verifiedMs: time)
            #expect(await cache.accept(reply, for: key) == nil)
        }
        let icons = SiteIcons(loader: cache)
        let legacy = try JSONDecoder().decode(InsightIcon.self, from: Data("""
            {"domain":"apple.com","service":"apple.com","image":"\(data)"}
            """.utf8))
        await icons.refresh(sites) { _ in legacy }
        #expect(icons.icon(for: key) != nil)
        #expect(await cache.cached(key) == nil)
        clock.advance(300)
        #expect(icons.icon(for: key) == nil)
    }

    @Test @MainActor func clockRollbackDoesNotBlockAReplacement() async {
        defer { try? FileManager.default.removeItem(at: dir) }
        let key = "apple.com"
        let sites = [site(key, key)]
        let icons = SiteIcons(loader: loader())
        await icons.refresh(sites) { domain in
            InsightIcon(domain: domain, image: png(size: 32).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        clock.advance(-60)
        #expect(icons.icon(for: key) == nil)
        #expect(await loader().cached(key) == nil)
        await icons.refresh(sites) { domain in
            InsightIcon(domain: domain, image: png(size: 48).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        #expect(icons.icon(for: key)?.image.width == 48)
    }

    @Test @MainActor func staleImagesRefreshWithoutScrollingAndFailedChecksNeverExtendTheirAge() async {
        defer { try? FileManager.default.removeItem(at: dir) }
        let key = "apple.com"
        let sites = [site(key, key)]
        let icons = SiteIcons(loader: loader())
        await icons.refresh(sites) { domain in
            InsightIcon(domain: domain, image: png(size: 32).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        clock.advance(14 * 86_400)
        let restarted = SiteIcons(loader: loader())
        for _ in 0..<100 { #expect(restarted.icon(for: key) == nil) }
        await restarted.refresh(sites) { domain in
            #expect(restarted.icon(for: domain)?.image.width == 32)
            return InsightIcon(domain: domain, image: png(size: 48).base64EncodedString(), service: domain, verifiedMs: nowMs)
        }
        #expect(restarted.icon(for: key)?.image.width == 48)
        clock.advance(14 * 86_400)
        var attempts = 0
        for _ in 0..<2 {
            await restarted.refresh(sites) { _ in attempts += 1; throw CancellationError() }
        }
        #expect(attempts == 1)
        #expect(restarted.icon(for: key)?.image.width == 48)
        clock.advance(46 * 86_400)
        #expect(restarted.icon(for: key) == nil)
        #expect(await loader().cached(key) == nil)
    }

    @Test @MainActor func diskAndMemoryAreBounded() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let icons = SiteIcons(loader: loader())
        let data = png(size: 32).base64EncodedString()
        for i in 0...SiteIconLoader.capacity {
            let name = "site" + String(i) + ".com"
            await icons.refresh([site(name, name)]) { domain in
                InsightIcon(domain: domain, image: data, service: domain, verifiedMs: nowMs)
            }
            clock.advance(1)
        }
        #expect(icons.icon(for: "site0.com") == nil)
        #expect(await loader().cached("site0.com") == nil)
        let files = try FileManager.default.contentsOfDirectory(atPath: dir.appending(path: "domains-v3").path)
        #expect(files.count == SiteIconLoader.capacity)
        #expect(icons.icon(for: "site1.com") != nil)
    }

    @MainActor @Test(.enabled(if: ProcessInfo.processInfo.environment["RIVULET_INSIGHT_ACK"] != nil))
    func replayDomainSources() async throws {
        defer { try? FileManager.default.removeItem(at: dir) }
        let ack = try #require(ProcessInfo.processInfo.environment["RIVULET_INSIGHT_ACK"])
        let folder = URL(fileURLWithPath: ack).deletingLastPathComponent()
        let report = try JSONDecoder().decode(InsightServices.self, from: Data(contentsOf: folder.appending(path: "sites.json")))
        let sites = try #require(report.sites)
        // Independent labels for all observed hosts, including private suffixes
        // and domains with no eligible download. Do not derive these from the report.
        let positives = [
            "youtube.com": ["www.youtube.com"], "youtu.be": ["youtu.be"],
            "google.com": ["accounts.google.com", "play.google.com", "www.google.com"],
            "spotify.com": ["edge.spotify.com"], "github.com": ["api.github.com"],
            "tenant.github.io": ["cdn.tenant.github.io", "tenant.github.io"],
            "chatgpt.com": ["chatgpt.com", "ws.chatgpt.com"], "openai.com": ["chat.openai.com"],
            "example.co.uk": ["www.example.co.uk"], "t3.codes": ["relay.t3.codes", "clerk.t3.codes"],
        ]
        let negatives = ["apple.com": ["api.music.apple.com"], "video.test": ["cdn.video.test"], "com.example": ["edge.spotify.com.example"]]
        let expected = positives.merging(negatives) { first, _ in first }
        #expect(sites.map(\.name).sorted() == expected.keys.sorted())
        for site in sites {
            #expect(site.kind == .domain)
            #expect(site.hosts.sorted() == expected[site.name]?.sorted())
            #expect(site.iconDomain == (positives[site.name] == nil ? nil : site.name))
        }
        let icons = SiteIcons(loader: loader())
        var requests: [String] = []
        let data = png(size: 96).base64EncodedString()
        await icons.refresh(sites) { domain in
            requests.append(domain)
            return InsightIcon(domain: domain, image: data, service: domain, verifiedMs: nowMs)
        }
        #expect(requests.sorted() == positives.keys.sorted())
        var input = HomeLayersTests().input(.rule)
        input.services = report
        let items = HomeLayers.serviceSummary(input, limit: .max).rows
        #expect(Set(items.compactMap(\.siteDomain)) == Set(expected.keys))
        func visibleSources(_ cache: SiteIcons) -> Int {
            var seen = Set<String>()
            for item in items {
                guard let domain = item.siteDomain else { continue }
                let image = cache.icon(for: domain)
                if positives[domain] != nil {
                    #expect(image?.image.width == 64, "missing icon on \(domain)")
                    if image?.image.width == 64 { seen.insert(domain) }
                } else { #expect(image == nil) }
            }
            return seen.count
        }
        let shown = visibleSources(icons)
        let fresh = SiteIcons(loader: loader())
        for cache in [icons, fresh] {
            await cache.refresh(sites) { _ in Issue.record("fresh domain requested again"); throw CancellationError() }
            #expect(visibleSources(cache) == positives.count)
        }
        let kept = visibleSources(fresh)
        try JSONEncoder().encode([shown, kept]).write(to: folder.appending(path: "apple.icons"))
        #expect(shown == positives.count && kept == positives.count)
    }
}
