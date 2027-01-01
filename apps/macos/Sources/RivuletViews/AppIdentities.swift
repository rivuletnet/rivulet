import RivuletKit
import SwiftUI
#if os(macOS)
import AppKit
#endif

/// The app a connection came from, as this device knows it: the kernel gives a macOS
/// bundle identifier (or an executable's name), and the Mac has the app's name and icon.
/// Looked up once per identifier; one this device cannot find keeps its raw value and no
/// icon.
@MainActor
public final class AppIdentities {
    public static let shared = AppIdentities()

    public struct Identity {
        public let name: String
        #if os(macOS)
        public let icon: NSImage?
        #endif
    }

    private var cache: [String: Identity?] = [:]
    #if os(macOS)
    private struct Look: Hashable { let app: String, size: CGFloat, scale: CGFloat, dark: Bool }
    private var pictures: [Look: CGImage] = [:]
    #endif

    /// The app's name and icon, nil when this device does not know it.
    public func identity(_ app: String) -> Identity? {
        if let hit = cache[app] { return hit }
        var found: Identity?
        #if os(macOS)
        // A bundle identifier has a dot; an executable's name looked up as one could only
        // find a stranger.
        if app.contains("."), !app.contains("/"), let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: app) {
            var name = FileManager.default.displayName(atPath: url.path)
            if name.hasSuffix(".app") { name = String(name.dropLast(4)) }
            found = Identity(name: name.isEmpty ? app : name, icon: NSWorkspace.shared.icon(forFile: url.path))
        }
        #endif
        cache[app] = found
        return found
    }

    #if os(macOS)
    /// The icon as it looks at `size`. Drawing the system's own image asks another process
    /// each time and waits for it, so it is asked once for each look.
    func picture(_ app: String, size: CGFloat, scale: CGFloat, dark: Bool) -> CGImage? {
        let look = Look(app: app, size: size, scale: scale, dark: dark)
        if let hit = pictures[look] { return hit }
        guard let icon = identity(app)?.icon else { return nil }
        var picture: CGImage?
        NSAppearance(named: dark ? .darkAqua : .aqua)?.performAsCurrentDrawingAppearance {
            var place = NSRect(x: 0, y: 0, width: size, height: size)
            let hints: [NSImageRep.HintKey: Any] = [.ctm: AffineTransform(scale: scale), .interpolation: NSImageInterpolation.high.rawValue]
            picture = icon.cgImage(forProposedRect: &place, context: nil, hints: hints)
        }
        pictures[look] = picture
        return picture
    }
    #endif

    /// The app's name, else the value the kernel gave.
    public func name(_ app: String) -> String { identity(app)?.name ?? app }
}

#if os(macOS)
/// The icon of an app this Mac has.
package struct AppImage: View {
    let app: String
    let size: CGFloat
    @Environment(\.displayScale) private var scale
    @Environment(\.colorScheme) private var scheme

    package init(app: String, size: CGFloat) {
        self.app = app
        self.size = size
    }

    package var body: some View {
        if let picture = AppIdentities.shared.picture(app, size: size, scale: scale, dark: scheme == .dark) {
            Image(decorative: picture, scale: scale).resizable().interpolation(.high).frame(width: size, height: size)
        }
    }
}
#endif

/// An app's icon at `size`, or the shared placeholder.
public struct AppIconView: View {
    let app: String?
    var size: CGFloat

    public init(app: String?, size: CGFloat = 16) {
        self.app = app
        self.size = size
    }

    public var body: some View {
        #if os(macOS)
        if let app, AppIdentities.shared.identity(app)?.icon != nil {
            AppImage(app: app, size: size)
        } else {
            placeholder
        }
        #else
        placeholder
        #endif
    }

    private var placeholder: some View {
        RoundedRectangle(cornerRadius: size * 0.24, style: .continuous).fill(Theme.fill)
            .overlay(Image(systemName: "app.dashed").font(.system(size: size * 0.56, weight: .medium)).foregroundStyle(Theme.t4))
            .frame(width: size, height: size)
    }
}

/// `+64`: records the kernel had that the list did not read; nothing when it read them all.
public struct OmittedBadge: View {
    let count: UInt64

    public init(count: UInt64) {
        self.count = count
    }

    public var body: some View {
        if count > 0 {
            Text("+\(count)").font(.system(size: HomeMetrics.compact ? 13 : 11, weight: .medium).monospacedDigit())
                .foregroundStyle(Theme.t3)
                .padding(.horizontal, 5).padding(.vertical, 1)
                .background(Theme.fill, in: Capsule())
                .fixedSize()
                .help(L("另有 %@ 条记录没有读入", count))
                .accessibilityLabel(L("另有 %@ 条记录没有读入", count))
        }
    }
}
