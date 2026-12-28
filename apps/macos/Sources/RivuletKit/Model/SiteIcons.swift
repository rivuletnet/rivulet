import CoreGraphics
import CryptoKit
import Foundation
import ImageIO
import Observation
import RivuletControl
import UniformTypeIdentifiers

/// Image decoding and scaling.
public enum SiteIconImage {
    /// Check dimensions before allocating pixels, including individual ICO frames.
    private static func frame(_ source: CGImageSource, _ i: Int, minSide: Int, maxSide: Int) -> Int? {
        guard let p = CGImageSourceCopyPropertiesAtIndex(source, i, nil) as? [CFString: Any],
            let w = p[kCGImagePropertyPixelWidth] as? Int, let h = p[kCGImagePropertyPixelHeight] as? Int,
            min(w, h) >= minSide, max(w, h) <= maxSide, max(w, h) <= 2 * min(w, h) else { return nil }
        return min(w, h)
    }

    public static func png(from data: Data, size: Int = 64, minSide: Int = 2) -> Data? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
            (1...64).contains(CGImageSourceGetCount(source)),
            let largest = (0..<CGImageSourceGetCount(source)).compactMap({ i in
                frame(source, i, minSide: minSide, maxSide: 1024).map { (i, $0) }
            }).max(by: { $0.1 < $1.1 })?.0 else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: size,
            kCGImageSourceCreateThumbnailWithTransform: true,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, largest, options as CFDictionary),
            image.width >= minSide, image.height >= minSide, visible(image) else { return nil }
        let out = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(out, UTType.png.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(dest, image, nil)
        return CGImageDestinationFinalize(dest) ? out as Data : nil
    }

    public static func image(_ png: Data, minSide: Int = 2) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(png as CFData, nil) else { return nil }
        guard frame(source, 0, minSide: minSide, maxSide: 64) != nil,
            let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
            (minSide...64).contains(image.width), (minSide...64).contains(image.height), visible(image) else { return nil }
        return image
    }

    /// Both tests sample the normalized RGBA image, at most 64 by 64.
    private static func checkAlpha(_ image: CGImage, _ test: (Int, Int, UnsafeBufferPointer<UInt8>) -> Bool) -> Bool {
        let (w, h) = (image.width, image.height)
        guard w >= 2, h >= 2,
            let ctx = CGContext(
                data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4, space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return false }
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        guard let data = ctx.data else { return false }
        return withExtendedLifetime(ctx) {
            test(w, h, UnsafeBufferPointer(start: data.assumingMemoryBound(to: UInt8.self), count: w * h * 4))
        }
    }

    /// A successful decode can still be an invisible placeholder.
    private static func visible(_ image: CGImage) -> Bool {
        checkAlpha(image) { _, _, bytes in
            stride(from: 3, to: bytes.count, by: 4).contains { bytes[$0] > 16 }
        }
    }

    public static func opaqueCorners(_ image: CGImage) -> Bool {
        checkAlpha(image) { w, h, bytes in
            // One pixel in from each corner, past a rounded edge's antialiasing.
            let inset = max(1, min(w, h) / 16)
            let corners = [(inset, inset), (w - 1 - inset, inset), (inset, h - 1 - inset), (w - 1 - inset, h - 1 - inset)]
            return corners.allSatisfy { x, y in bytes[(y * w + x) * 4 + 3] > 240 }
        }
    }
}

/// Only an explicit domain grant in the live report can start a request.
extension InsightSite {
    var iconKey: String? {
        guard kind == .domain, iconDomain == name, ServiceLabel.isDomain(name) else { return nil }
        return name
    }
}

/// Decode off the main actor. Keep only normalized thumbnails, in a
/// separate namespace from the old direct downloads and product images.
actor SiteIconLoader {
    static let capacity = 128
    static let keep: TimeInterval = 14 * 86_400
    static let maxAge: TimeInterval = 60 * 86_400
    static let retry: TimeInterval = 5 * 60
    private static let byteLimit = 128 * 1024
    private let directory: URL
    nonisolated let now: @Sendable () -> Date

    init(directory: URL, now: @escaping @Sendable () -> Date = Date.init) {
        // v1 mtimes recorded receipt, so they cannot establish verification age.
        // The kernel read no names of sites for the icons in v2.
        self.directory = directory.appending(path: "domains-v3")
        self.now = now
    }

    private func file(_ domain: String) -> URL {
        let key = SHA256.hash(data: Data(domain.utf8)).map { String(format: "%02x", $0) }.joined()
        return directory.appending(path: key + ".png")
    }

    struct Cached: Sendable {
        let icon: SiteIcons.Icon
        let valid: Range<Date>
        let refreshAt: Date

        init?(_ png: Data, verified: Date?, now: Date) {
            // An older kernel can supply a preview for one retry interval only.
            let start = verified ?? now
            valid = start..<start.addingTimeInterval(verified == nil ? retry : maxAge)
            refreshAt = verified?.addingTimeInterval(keep) ?? valid.upperBound
            guard valid.contains(now), let image = SiteIconImage.image(png, minSide: 16) else { return nil }
            self.icon = SiteIcons.Icon(image: image, opaqueCorners: SiteIconImage.opaqueCorners(image))
        }
    }

    func cached(_ domain: String) -> Cached? {
        let url = file(domain)
        guard let info = try? url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey, .isRegularFileKey]) else { return nil }
        guard info.isRegularFile == true, let verified = info.contentModificationDate,
            let size = info.fileSize, (1...Self.byteLimit).contains(size),
            let data = try? Data(contentsOf: url), let cached = Cached(data, verified: verified, now: now())
        else {
            try? FileManager.default.removeItem(at: url)
            return nil
        }
        return cached
    }

    func accept(_ result: InsightIcon, for domain: String) -> Cached? {
        let verified = result.verifiedMs.map { Date(timeIntervalSince1970: Double($0) / 1000) }
        guard result.service == domain, result.domain == domain,
            let encoded = result.image, encoded.utf8.count <= ((Self.byteLimit + 2) / 3) * 4,
            let bytes = Data(base64Encoded: encoded), bytes.count <= Self.byteLimit,
            let png = SiteIconImage.png(from: bytes, minSide: 16), png.count <= Self.byteLimit,
            let cached = Cached(png, verified: verified, now: now()) else { return nil }
        if let verified { try? save(png, to: file(domain), verified: verified) }
        return cached
    }

    private func save(_ png: Data, to url: URL, verified: Date) throws {
        let fm = FileManager.default
        try fm.createDirectory(at: directory, withIntermediateDirectories: true)
        let files = try fm.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.contentModificationDateKey])
            .filter { $0.pathExtension == "png" && $0.lastPathComponent != url.lastPathComponent }
        if files.count >= Self.capacity {
            let oldest = files.map { file in
                (file, (try? file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast)
            }.sorted { $0.1 < $1.1 }
            for (file, _) in oldest.prefix(files.count - Self.capacity + 1) { try fm.removeItem(at: file) }
        }
        // Publish the thumbnail and its verification time in one rename.
        let staged = directory.appending(path: UUID().uuidString)
        try png.write(to: staged, options: .withoutOverwriting)
        defer { try? fm.removeItem(at: staged) }
        try fm.setAttributes([.modificationDate: verified], ofItemAtPath: staged.path)
        guard rename(staged.path, url.path) == 0 else { throw POSIXError(.EIO) }
    }
}

@MainActor @Observable
public final class SiteIcons {
    public static let shared = SiteIcons(loader: SiteIconLoader(directory: URL.cachesDirectory
        .appending(path: Bundle.main.bundleIdentifier ?? "Rivulet").appending(path: "site-icons")))

    public struct Icon: @unchecked Sendable {
        public let image: CGImage
        public let opaqueCorners: Bool
    }

    private struct Entry {
        let cached: SiteIconLoader.Cached?
        // A clock rollback must not leave a future retry blocking requests.
        let wait: Range<Date>
    }

    public private(set) var revision = 0
    @ObservationIgnored private var entries: [String: Entry] = [:]
    @ObservationIgnored private var refreshing: Set<String> = []
    package typealias Fetch = @MainActor @Sendable (String) async throws -> InsightIcon
    /// The sites the reports tell of, and how to ask for the icon of each.
    @ObservationIgnored private var offered: [String: (site: InsightSite, fetch: Fetch)] = [:]
    /// The domains a page has shown.
    @ObservationIgnored private var shown: Set<String> = []
    private let loader: SiteIconLoader

    init(loader: SiteIconLoader) {
        self.loader = loader
    }

    private func store(_ cached: SiteIconLoader.Cached?, for domain: String, nextTry: Date) {
        if entries[domain] == nil, entries.count >= SiteIconLoader.capacity,
            let oldest = entries.min(by: { $0.value.wait.upperBound < $1.value.wait.upperBound }) {
            entries[oldest.key] = nil
            if oldest.value.cached != nil { revision &+= 1 }
        }
        if entries[domain]?.cached?.valid != cached?.valid { revision &+= 1 }
        let now = loader.now()
        entries[domain] = Entry(cached: cached, wait: now..<max(now, nextTry))
    }

    /// The sites of a report. Icons kept on this device are there at once, but only those of
    /// sites a page shows are fetched: one web page brings dozens of domains nobody went to.
    package func offer(_ sites: [InsightSite], fetch: @escaping Fetch) async {
        if offered.count >= SiteIconLoader.capacity * 4 { offered.removeAll() }
        let known = sites.compactMap { site in site.iconKey.map { ($0, site) } }
        for (domain, site) in known { offered[domain] = (site, fetch) }
        for (domain, _) in known.prefix(SiteIconLoader.capacity) where entries[domain] == nil {
            guard !Task.isCancelled else { return }
            if let cached = await loader.cached(domain), entries[domain] == nil {
                store(cached, for: domain, nextTry: cached.refreshAt)
            }
        }
        await refresh(known.filter { shown.contains($0.0) }.map(\.1), fetch: fetch)
    }

    func refresh(_ sites: [InsightSite], fetch: (String) async throws -> InsightIcon) async {
        // Reserve each key before suspending, including across overlapping
        // reports. Warm the entire disk cache before waiting on a slow miss.
        var batch: [String] = []
        for site in sites {
            guard refreshing.count < SiteIconLoader.capacity else { break }
            if let domain = site.iconKey, entries[domain]?.wait.contains(loader.now()) != true,
                refreshing.insert(domain).inserted {
                batch.append(domain)
            }
        }
        defer { refreshing.subtract(batch) }
        for domain in batch where entries[domain]?.cached == nil {
            guard !Task.isCancelled else { return }
            if let cached = await loader.cached(domain) {
                store(cached, for: domain, nextTry: cached.refreshAt)
            }
        }
        for domain in batch {
            guard !Task.isCancelled else { return }
            guard entries[domain]?.wait.contains(loader.now()) != true else { continue }
            let previous = entries[domain]?.cached
            if let response = try? await fetch(domain), let cached = await loader.accept(response, for: domain) {
                // A stale fallback is still usable, but the kernel may retry in five minutes.
                let now = loader.now()
                let next = cached.refreshAt > now ? cached.refreshAt : now.addingTimeInterval(SiteIconLoader.retry)
                store(cached, for: domain, nextTry: next)
            } else if !Task.isCancelled {
                // A failed check never extends the original image's lifetime.
                store(previous, for: domain, nextTry: loader.now().addingTimeInterval(SiteIconLoader.retry))
            }
        }
    }

    /// The icon to show, from memory: scrolling waits for nothing. The first time a site is
    /// shown is what has its icon fetched.
    public func icon(for domain: String) -> Icon? {
        _ = revision
        if shown.insert(domain).inserted, let (site, fetch) = offered[domain] {
            Task { await refresh([site], fetch: fetch) }
        }
        guard let cached = entries[domain]?.cached, cached.valid.contains(loader.now()) else { return nil }
        return cached.icon
    }
}
